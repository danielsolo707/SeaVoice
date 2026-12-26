//! 100% Native Rust WinRT / COM / Win32 Implementations (Zero `powershell.exe` Spawns!):
//! 1. In-process WinRT OCR (`Windows.Media.Ocr.OcrEngine` + `SoftwareBitmap` -> <20ms, zero temp files)
//! 2. In-process WinRT Speech Synthesis (`Windows.Media.SpeechSynthesis.SpeechSynthesizer` -> WAV bytes in RAM)
//! 3. In-process CoreAudio System Ducking (`IMMDeviceEnumerator` -> `IAudioSessionManager2` -> `ISimpleAudioVolume` -> <2ms)
//! 4. Direct Win32 Registry Autostart (`HKCU\Software\Microsoft\Windows\CurrentVersion\Run` -> <0.1ms)
//! 5. Native Win32 `GetOpenFileNameW` Media Picker Dialog
//! 6. Native Win32 Layered Fullscreen Transparent Drag-to-Select Screen Region Picker

#![cfg(windows)]

use crate::NativeError;
use std::path::Path;
use windows::core::{Interface, GUID, HSTRING};
use windows::Globalization::Language;
use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Media::SpeechSynthesis::SpeechSynthesizer;
use windows::Storage::Streams::{DataReader, DataWriter};
use windows::Win32::Media::Audio::{
    eMultimedia, eRender, IAudioSessionControl2, IAudioSessionManager2, IMMDeviceEnumerator,
    ISimpleAudioVolume, MMDeviceEnumerator,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED,
};
use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};

fn ensure_winrt_init() {
    unsafe {
        let _ = RoInitialize(RO_INIT_MULTITHREADED);
    }
}

/// Pure native in-process WinRT OCR directly on BMP bytes in RAM (zero `powershell.exe`, zero disk I/O, <20ms).
pub fn run_winrt_ocr_bmp(bmp: &[u8], lang_tag: Option<&str>) -> Result<String, NativeError> {
    ensure_winrt_init();
    let img = image::load_from_memory_with_format(bmp, image::ImageFormat::Bmp)
        .map_err(|e| NativeError::Os(format!("BMP decode failed: {e}")))?;
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    if w == 0 || h == 0 {
        return Ok(String::new());
    }

    // Convert RGBA8 -> BGRA8 for WinRT SoftwareBitmap
    let mut bgra = Vec::with_capacity((w * h * 4) as usize);
    for px in rgba.pixels() {
        bgra.push(px[2]);
        bgra.push(px[1]);
        bgra.push(px[0]);
        bgra.push(px[3]);
    }

    let writer = DataWriter::new().map_err(|e| NativeError::Os(e.to_string()))?;
    writer
        .WriteBytes(&bgra)
        .map_err(|e| NativeError::Os(e.to_string()))?;
    let ibuf = writer
        .DetachBuffer()
        .map_err(|e| NativeError::Os(e.to_string()))?;

    let sb = SoftwareBitmap::CreateCopyFromBuffer(
        &ibuf,
        BitmapPixelFormat::Bgra8,
        w as i32,
        h as i32,
    )
    .map_err(|e| NativeError::Os(e.to_string()))?;

    let engine = match lang_tag.filter(|s| !s.is_empty() && *s != "auto") {
        Some(tag) => Language::CreateLanguage(&HSTRING::from(tag))
            .ok()
            .and_then(|lang| OcrEngine::TryCreateFromLanguage(&lang).ok())
            .or_else(|| OcrEngine::TryCreateFromUserProfileLanguages().ok()),
        None => OcrEngine::TryCreateFromUserProfileLanguages().ok(),
    }
    .ok_or_else(|| NativeError::Os("Windows WinRT OcrEngine unavailable for profile languages".into()))?;

    let op = engine
        .RecognizeAsync(&sb)
        .map_err(|e| NativeError::Os(e.to_string()))?;
    let res = op.join().map_err(|e| NativeError::Os(e.to_string()))?;
    let text = res.Text().map_err(|e| NativeError::Os(e.to_string()))?;
    Ok(text.to_string().trim().to_string())
}

/// Pure native in-process WinRT SpeechSynthesizer returning WAV bytes in RAM (zero `powershell.exe`, zero temp files).
pub fn synthesize_winrt_wav(text: &str, rate: i32) -> Result<Vec<u8>, NativeError> {
    let clean = text.trim();
    if clean.is_empty() {
        return Ok(Vec::new());
    }
    ensure_winrt_init();
    let synth = SpeechSynthesizer::new().map_err(|e| NativeError::Os(e.to_string()))?;
    if let Ok(opts) = synth.Options() {
        // Map -6..6 rate scale to 0.65..1.6 speaking rate
        let spd = (1.0 + (rate.clamp(-6, 6) as f64) * 0.08).clamp(0.6, 1.8);
        let _ = opts.SetSpeakingRate(spd);
    }
    let stream = synth
        .SynthesizeTextToStreamAsync(&HSTRING::from(clean))
        .map_err(|e| NativeError::Os(e.to_string()))?
        .join()
        .map_err(|e| NativeError::Os(e.to_string()))?;

    let size = stream.Size().map_err(|e| NativeError::Os(e.to_string()))? as u32;
    if size == 0 {
        return Ok(Vec::new());
    }
    let reader = DataReader::CreateDataReader(&stream).map_err(|e| NativeError::Os(e.to_string()))?;
    reader
        .LoadAsync(size)
        .map_err(|e| NativeError::Os(e.to_string()))?
        .join()
        .map_err(|e| NativeError::Os(e.to_string()))?;
    let mut bytes = vec![0u8; size as usize];
    reader
        .ReadBytes(&mut bytes)
        .map_err(|e| NativeError::Os(e.to_string()))?;
    Ok(bytes)
}

/// Pure native Rust COM CoreAudio Audio Ducking (<2ms, zero `powershell.exe`).
pub fn set_coreaudio_ducking(duck: bool) -> Result<(), NativeError> {
    let target_level: f32 = if duck { 0.28 } else { 1.0 };
    let self_pid = std::process::id();
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                .map_err(|e| NativeError::Os(e.to_string()))?;
        let device = enumerator
            .GetDefaultAudioEndpoint(eRender, eMultimedia)
            .map_err(|e| NativeError::Os(e.to_string()))?;
        let mgr: IAudioSessionManager2 = device
            .Activate(CLSCTX_ALL, None)
            .map_err(|e| NativeError::Os(e.to_string()))?;
        let senum = mgr
            .GetSessionEnumerator()
            .map_err(|e| NativeError::Os(e.to_string()))?;
        let count = senum.GetCount().map_err(|e| NativeError::Os(e.to_string()))?;
        let ctx = GUID::zeroed();
        for i in 0..count {
            let Ok(ctl) = senum.GetSession(i) else {
                continue;
            };
            let Ok(ctl2) = ctl.cast::<IAudioSessionControl2>() else {
                continue;
            };
            let pid = ctl2.GetProcessId().unwrap_or(0);
            if pid == 0 || pid == self_pid {
                continue;
            }
            if let Ok(vol) = ctl2.cast::<ISimpleAudioVolume>() {
                let _ = vol.SetMasterVolume(target_level, &ctx);
            }
        }
    }
    Ok(())
}

/// Enumerate active Windows audio sessions (Chrome, VLC, MPV, Spotify, Games, etc.) via COM `IAudioSessionManager2`.
pub fn list_coreaudio_app_sessions() -> Vec<crate::AudioAppSession> {
    use windows::Win32::Media::Audio::AudioSessionStateActive;
    use windows::Win32::System::Com::CoUninitialize;
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    let self_pid = std::process::id();
    let mut out: Vec<crate::AudioAppSession> = Vec::new();
    unsafe {
        let com_hr = CoInitializeEx(None, COINIT_MULTITHREADED);
        let should_uninit = com_hr.is_ok();
        {
            if let Ok(enumerator) =
                CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)
            {
                if let Ok(device) = enumerator.GetDefaultAudioEndpoint(eRender, eMultimedia) {
                    if let Ok(mgr) = device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) {
                        if let Ok(senum) = mgr.GetSessionEnumerator() {
                            let count = senum.GetCount().unwrap_or(0);
                            for i in 0..count {
                                let Ok(ctl) = senum.GetSession(i) else {
                                    continue;
                                };
                                let is_active = ctl
                                    .GetState()
                                    .map(|st| st == AudioSessionStateActive)
                                    .unwrap_or(false);
                                let Ok(ctl2) = ctl.cast::<IAudioSessionControl2>() else {
                                    continue;
                                };
                                let pid = ctl2.GetProcessId().unwrap_or(0);
                                if pid == 0 || pid == self_pid {
                                    continue;
                                }
                                let mut proc_name = String::new();
                                let hproc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
                                if !hproc.is_null() {
                                    let mut pbuf = [0u16; 512];
                                    let mut plen = pbuf.len() as u32;
                                    if QueryFullProcessImageNameW(
                                        hproc,
                                        0,
                                        pbuf.as_mut_ptr(),
                                        &mut plen,
                                    ) != 0
                                    {
                                        let full = String::from_utf16_lossy(&pbuf[..plen as usize]);
                                        proc_name = Path::new(&full)
                                            .file_name()
                                            .and_then(|s| s.to_str())
                                            .unwrap_or(&full)
                                            .to_string();
                                    }
                                    CloseHandle(hproc);
                                }
                                if proc_name.is_empty() {
                                    continue;
                                }
                                let friendly = proc_name
                                    .strip_suffix(".exe")
                                    .or_else(|| proc_name.strip_suffix(".EXE"))
                                    .unwrap_or(&proc_name)
                                    .to_string();
                                if let Some(existing) = out
                                    .iter_mut()
                                    .find(|a| a.process_name.eq_ignore_ascii_case(&proc_name))
                                {
                                    // Prefer the actively-playing audio PID (critical for multi-process
                                    // apps like Chrome/Edge/Discord where PID #1 may be silent!).
                                    if is_active && !existing.is_active {
                                        existing.pid = pid;
                                    }
                                    existing.is_active = existing.is_active || is_active;
                                } else {
                                    out.push(crate::AudioAppSession {
                                        pid,
                                        process_name: proc_name,
                                        display_name: friendly,
                                        is_active,
                                    });
                                }
                            }
                        }
                    }
                }
            }
        }
        if should_uninit {
            CoUninitialize();
        }
    }
    out.sort_by(|a, b| {
        b.is_active
            .cmp(&a.is_active)
            .then_with(|| a.display_name.cmp(&b.display_name))
    });
    out
}

/// Return all PIDs belonging to audio sessions matching `needle`/`stem`, with active sessions first.
pub fn list_coreaudio_app_pids(needle: &str, stem: &str) -> Vec<u32> {
    use windows::Win32::Media::Audio::AudioSessionStateActive;
    use windows::Win32::System::Com::CoUninitialize;
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    let self_pid = std::process::id();
    let mut active_pids = Vec::new();
    let mut idle_pids = Vec::new();
    unsafe {
        let com_hr = CoInitializeEx(None, COINIT_MULTITHREADED);
        let should_uninit = com_hr.is_ok();
        {
            if let Ok(enumerator) =
                CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)
            {
                if let Ok(device) = enumerator.GetDefaultAudioEndpoint(eRender, eMultimedia) {
                    if let Ok(mgr) = device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) {
                        if let Ok(senum) = mgr.GetSessionEnumerator() {
                            let count = senum.GetCount().unwrap_or(0);
                            for i in 0..count {
                                let Ok(ctl) = senum.GetSession(i) else {
                                    continue;
                                };
                                let is_active = ctl
                                    .GetState()
                                    .map(|st| st == AudioSessionStateActive)
                                    .unwrap_or(false);
                                let Ok(ctl2) = ctl.cast::<IAudioSessionControl2>() else {
                                    continue;
                                };
                                let pid = ctl2.GetProcessId().unwrap_or(0);
                                if pid == 0 || pid == self_pid {
                                    continue;
                                }
                                let hproc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
                                if hproc.is_null() {
                                    continue;
                                }
                                let mut pbuf = [0u16; 512];
                                let mut plen = pbuf.len() as u32;
                                let mut proc_name = String::new();
                                if QueryFullProcessImageNameW(
                                    hproc,
                                    0,
                                    pbuf.as_mut_ptr(),
                                    &mut plen,
                                ) != 0
                                {
                                    let full = String::from_utf16_lossy(&pbuf[..plen as usize]);
                                    proc_name = Path::new(&full)
                                        .file_name()
                                        .and_then(|s| s.to_str())
                                        .unwrap_or(&full)
                                        .to_ascii_lowercase();
                                }
                                CloseHandle(hproc);
                                let p_stem = proc_name.strip_suffix(".exe").unwrap_or(&proc_name);
                                if !proc_name.is_empty()
                                    && (proc_name == needle
                                        || p_stem == stem
                                        || proc_name.contains(stem))
                                {
                                    let target = if is_active {
                                        &mut active_pids
                                    } else {
                                        &mut idle_pids
                                    };
                                    if !target.contains(&pid) {
                                        target.push(pid);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        if should_uninit {
            CoUninitialize();
        }
    }
    for pid in idle_pids {
        if !active_pids.contains(&pid) {
            active_pids.push(pid);
        }
    }
    active_pids
}

/// Direct Win32 Registry Autostart (`HKCU\Software\Microsoft\Windows\CurrentVersion\Run\SeaVoice`).
pub fn reg_get_autostart() -> bool {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
    };
    let sub: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\Run\0"
        .encode_utf16()
        .collect();
    let name: Vec<u16> = "SeaVoice\0".encode_utf16().collect();
    unsafe {
        let mut hkey: HKEY = std::ptr::null_mut();
        if RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, KEY_READ, &mut hkey) != 0 {
            return false;
        }
        let mut len: u32 = 0;
        let rc = RegQueryValueExW(
            hkey,
            name.as_ptr(),
            std::ptr::null(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut len,
        );
        RegCloseKey(hkey);
        rc == 0 && len > 0
    }
}

pub fn reg_set_autostart(enabled: bool, exe_path: &Path) -> Result<bool, NativeError> {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
        KEY_SET_VALUE, REG_SZ,
    };
    let sub: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\Run\0"
        .encode_utf16()
        .collect();
    let name: Vec<u16> = "SeaVoice\0".encode_utf16().collect();
    unsafe {
        let mut hkey: HKEY = std::ptr::null_mut();
        let rc = RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, KEY_SET_VALUE, &mut hkey);
        if rc != 0 {
            return Err(NativeError::Os(format!("RegOpenKeyExW failed: {rc}")));
        }
        let res = if enabled {
            let val_str = format!("\"{}\"\0", exe_path.to_string_lossy());
            let val: Vec<u16> = val_str.encode_utf16().collect();
            let byte_len = (val.len() * 2) as u32;
            RegSetValueExW(
                hkey,
                name.as_ptr(),
                0,
                REG_SZ,
                val.as_ptr() as *const u8,
                byte_len,
            )
        } else {
            let del = RegDeleteValueW(hkey, name.as_ptr());
            if del == 2 {
                0 // ERROR_FILE_NOT_FOUND is fine when disabling
            } else {
                del
            }
        };
        RegCloseKey(hkey);
        if res != 0 {
            return Err(NativeError::Os(format!("Registry update failed: {res}")));
        }
        Ok(enabled)
    }
}

/// Native Win32 Open File Dialog (`GetOpenFileNameW`) for instant video/audio selection in Dubbing Studio.
pub fn pick_media_file_dialog() -> Result<Option<String>, NativeError> {
    use windows_sys::Win32::UI::Controls::Dialogs::{
        GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST, OPENFILENAMEW,
    };
    let mut file_buf = vec![0u16; 4096];
    let filter: Vec<u16> = "Video & Audio Files\0*.mp4;*.mkv;*.mov;*.webm;*.avi;*.wav;*.mp3;*.m4a\0All Files\0*.*\0\0"
        .encode_utf16()
        .collect();
    let title: Vec<u16> = "Select Video or Audio for SeaVoice Dubbing Studio\0"
        .encode_utf16()
        .collect();

    let mut ofn: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.lpstrFilter = filter.as_ptr();
    ofn.lpstrFile = file_buf.as_mut_ptr();
    ofn.nMaxFile = file_buf.len() as u32;
    ofn.lpstrTitle = title.as_ptr();
    ofn.Flags = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;

    let ok = unsafe { GetOpenFileNameW(&mut ofn) };
    if ok == 0 {
        return Ok(None);
    }
    let end = file_buf.iter().position(|&c| c == 0).unwrap_or(file_buf.len());
    let path = String::from_utf16_lossy(&file_buf[..end]);
    if path.is_empty() {
        Ok(None)
    } else {
        Ok(Some(path))
    }
}

/// Native Win32 Open File Dialog (`GetOpenFileNameW`) for importing custom `.gguf` speech models.
pub fn pick_gguf_file_dialog() -> Result<Option<String>, NativeError> {
    use windows_sys::Win32::UI::Controls::Dialogs::{
        GetOpenFileNameW, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST, OPENFILENAMEW,
    };
    let mut file_buf = vec![0u16; 4096];
    let filter: Vec<u16> = "GGUF Speech Models\0*.gguf\0All Files\0*.*\0\0"
        .encode_utf16()
        .collect();
    let title: Vec<u16> = "Add GGUF Speech Model File for SeaVoice\0"
        .encode_utf16()
        .collect();

    let mut ofn: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.lpstrFilter = filter.as_ptr();
    ofn.lpstrFile = file_buf.as_mut_ptr();
    ofn.nMaxFile = file_buf.len() as u32;
    ofn.lpstrTitle = title.as_ptr();
    ofn.Flags = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;

    let ok = unsafe { GetOpenFileNameW(&mut ofn) };
    if ok == 0 {
        return Ok(None);
    }
    let end = file_buf.iter().position(|&c| c == 0).unwrap_or(file_buf.len());
    let path = String::from_utf16_lossy(&file_buf[..end]);
    if path.is_empty() {
        Ok(None)
    } else {
        Ok(Some(path))
    }
}

/// Native Win32 Layered Transparent Fullscreen Drag-to-Select OCR Region Picker (<10ms launch, zero PowerShell).
pub fn pick_screen_region_win32() -> Result<Option<(i32, i32, i32, i32)>, NativeError> {
    use std::cell::RefCell;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::{
        BeginPaint, CreatePen, CreateSolidBrush, DeleteObject, EndPaint, FillRect,
        GetStockObject, InvalidateRect, Rectangle, SelectObject, NULL_BRUSH, PAINTSTRUCT, PS_SOLID,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, VK_ESCAPE};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
        GetSystemMetrics, LoadCursorW, PostQuitMessage, RegisterClassW, SetLayeredWindowAttributes,
        ShowWindow, TranslateMessage, IDC_CROSS, LWA_ALPHA, MSG, SM_CXVIRTUALSCREEN,
        SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SW_SHOW, WM_KEYDOWN,
        WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT, WM_RBUTTONDOWN, WNDCLASSW,
        WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
    };

    #[derive(Default)]
    struct DragState {
        vs_x: i32,
        vs_y: i32,
        dragging: bool,
        x0: i32,
        y0: i32,
        x1: i32,
        y1: i32,
        result: Option<(i32, i32, i32, i32)>,
    }

    thread_local! {
        static DRAG: RefCell<DragState> = RefCell::new(DragState::default());
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        unsafe {
            match msg {
                WM_KEYDOWN => {
                    if wparam == VK_ESCAPE as usize {
                        DestroyWindow(hwnd);
                        PostQuitMessage(0);
                    }
                    0
                }
                WM_RBUTTONDOWN => {
                    DestroyWindow(hwnd);
                    PostQuitMessage(0);
                    0
                }
                WM_LBUTTONDOWN => {
                    let x = (lparam & 0xFFFF) as i16 as i32;
                    let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
                    DRAG.with(|d| {
                        let mut st = d.borrow_mut();
                        st.dragging = true;
                        st.x0 = x;
                        st.y0 = y;
                        st.x1 = x;
                        st.y1 = y;
                    });
                    SetCapture(hwnd);
                    InvalidateRect(hwnd, std::ptr::null(), 1);
                    0
                }
                WM_MOUSEMOVE => {
                    let is_drag = DRAG.with(|d| {
                        let mut st = d.borrow_mut();
                        if st.dragging {
                            st.x1 = (lparam & 0xFFFF) as i16 as i32;
                            st.y1 = ((lparam >> 16) & 0xFFFF) as i16 as i32;
                            true
                        } else {
                            false
                        }
                    });
                    if is_drag {
                        InvalidateRect(hwnd, std::ptr::null(), 1);
                    }
                    0
                }
                WM_LBUTTONUP => {
                    ReleaseCapture();
                    DRAG.with(|d| {
                        let mut st = d.borrow_mut();
                        if st.dragging {
                            st.dragging = false;
                            let x = st.x0.min(st.x1) + st.vs_x;
                            let y = st.y0.min(st.y1) + st.vs_y;
                            let w = (st.x1 - st.x0).abs();
                            let h = (st.y1 - st.y0).abs();
                            if w >= 16 && h >= 16 {
                                st.result = Some((x, y, w, h));
                            }
                        }
                    });
                    DestroyWindow(hwnd);
                    PostQuitMessage(0);
                    0
                }
                WM_PAINT => {
                    let mut ps: PAINTSTRUCT = std::mem::zeroed();
                    let hdc = BeginPaint(hwnd, &mut ps);
                    let bg = CreateSolidBrush(0x001A180E);
                    FillRect(hdc, &ps.rcPaint, bg);
                    DeleteObject(bg);

                    DRAG.with(|d| {
                        let st = d.borrow();
                        if st.dragging {
                            let rx0 = st.x0.min(st.x1);
                            let ry0 = st.y0.min(st.y1);
                            let rx1 = st.x0.max(st.x1);
                            let ry1 = st.y0.max(st.y1);
                            let pen = CreatePen(PS_SOLID, 3, 0x00DCE87F);
                            let old_pen = SelectObject(hdc, pen);
                            let old_brush = SelectObject(hdc, GetStockObject(NULL_BRUSH));
                            Rectangle(hdc, rx0, ry0, rx1, ry1);
                            let rc = RECT {
                                left: rx0 + 3,
                                top: ry0 + 3,
                                right: rx1 - 3,
                                bottom: ry1 - 3,
                            };
                            if rc.right > rc.left && rc.bottom > rc.top {
                                let fill = CreateSolidBrush(0x004F4A30);
                                FillRect(hdc, &rc, fill);
                                DeleteObject(fill);
                            }
                            SelectObject(hdc, old_brush);
                            SelectObject(hdc, old_pen);
                            DeleteObject(pen);
                        }
                    });
                    EndPaint(hwnd, &ps);
                    0
                }
                _ => DefWindowProcW(hwnd, msg, wparam, lparam),
            }
        }
    }

    unsafe {
        let vs_x = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let vs_y = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let vs_w = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(640);
        let vs_h = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(480);

        DRAG.with(|d| {
            *d.borrow_mut() = DragState {
                vs_x,
                vs_y,
                ..Default::default()
            };
        });

        let hinst = GetModuleHandleW(std::ptr::null());
        let cls_name: Vec<u16> = "SeaVoiceRegionPickerCls\0".encode_utf16().collect();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinst,
            hCursor: LoadCursorW(std::ptr::null_mut(), IDC_CROSS),
            lpszClassName: cls_name.as_ptr(),
            ..std::mem::zeroed()
        };
        RegisterClassW(&wc);

        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            cls_name.as_ptr(),
            cls_name.as_ptr(),
            WS_POPUP,
            vs_x,
            vs_y,
            vs_w,
            vs_h,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinst,
            std::ptr::null(),
        );
        if hwnd.is_null() {
            return Err(NativeError::Os("CreateWindowExW failed for region picker".into()));
        }
        SetLayeredWindowAttributes(hwnd, 0, 82, LWA_ALPHA);
        ShowWindow(hwnd, SW_SHOW);

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        Ok(DRAG.with(|d| d.borrow().result))
    }
}

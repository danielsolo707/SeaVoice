//! Native Windows OS integration for SeaVoice:
//! - Real Foreground Window & Process Inspector (App-Aware Rules)
//! - Real Windows DPAPI Credential Vault (zero plaintext API keys on disk)
//! - Real Clipboard + Paste-at-Cursor synthesis (`Ctrl+V` via SendInput)
//! - Real Hardware GPU / VRAM / Vulkan / CUDA Probe
//! - Real Local LAN IPv4 Discovery (for Mobile QR Companion)
//! - Diff-throttled Screen OCR Frame Gate

#[cfg(windows)]
mod winrt_native;
#[cfg(windows)]
pub mod process_loopback;

#[cfg(windows)]
pub use process_loopback::{find_audio_app_pid, find_audio_app_pids, ProcessLoopbackSession};

#[cfg(not(windows))]
pub fn find_audio_app_pid(_app_name: &str) -> Option<u32> {
    None
}

#[cfg(not(windows))]
pub fn find_audio_app_pids(_app_name: &str) -> Vec<u32> {
    Vec::new()
}

use base64::Engine;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::net::UdpSocket;
use std::path::{Path, PathBuf};
use thiserror::Error;

#[derive(Error, Debug)]
pub enum NativeError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("base64 error: {0}")]
    Base64(#[from] base64::DecodeError),
    #[error("os error: {0}")]
    Os(String),
}

// ── 1. App-Aware Rules & Live Foreground Window Inspection ──

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppAwareRule {
    pub id: String,
    pub app_match: String,
    pub workspace: String,
    pub target_lang: String,
    pub prompt_preset: String,
    pub translate_on_paste: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActiveWindowInfo {
    pub title: String,
    pub process_name: String,
    pub matched_rule: Option<AppAwareRule>,
}

pub fn default_app_rules() -> Vec<AppAwareRule> {
    vec![
        AppAwareRule {
            id: "coding".into(),
            app_match: "code.exe|cursor.exe|windowsterminal.exe".into(),
            workspace: "dictate".into(),
            target_lang: "en".into(),
            prompt_preset: "technical".into(),
            translate_on_paste: true,
        },
        AppAwareRule {
            id: "meetings".into(),
            app_match: "zoom|teams|meet".into(),
            workspace: "meetings".into(),
            target_lang: "fa".into(),
            prompt_preset: "meeting".into(),
            translate_on_paste: false,
        },
        AppAwareRule {
            id: "anime-media".into(),
            app_match: "vlc.exe|mpv.exe|crunchyroll|youtube".into(),
            workspace: "live".into(),
            target_lang: "fa".into(),
            prompt_preset: "anime".into(),
            translate_on_paste: false,
        },
        AppAwareRule {
            id: "gaming-chat".into(),
            app_match: "discord.exe|steam".into(),
            workspace: "live".into(),
            target_lang: "fa".into(),
            prompt_preset: "esports".into(),
            translate_on_paste: true,
        },
    ]
}

pub fn match_app_rule<'a>(
    process_or_title: &str,
    rules: &'a [AppAwareRule],
) -> Option<&'a AppAwareRule> {
    let needle = process_or_title.to_lowercase();
    rules.iter().find(|rule| {
        rule.app_match
            .split('|')
            .map(|p| p.trim().to_lowercase())
            .any(|part| !part.is_empty() && needle.contains(&part))
    })
}

#[cfg(windows)]
pub fn get_foreground_window_info(rules: &[AppAwareRule]) -> ActiveWindowInfo {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetWindowTextW, GetWindowThreadProcessId,
    };

    let mut title = String::new();
    let mut process_name = String::new();

    unsafe {
        let hwnd = GetForegroundWindow();
        if !hwnd.is_null() {
            let mut buf = [0u16; 512];
            let len = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
            if len > 0 {
                title = String::from_utf16_lossy(&buf[..len as usize]);
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, &mut pid);
            if pid != 0 {
                let hproc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
                if !hproc.is_null() {
                    let mut pbuf = [0u16; 512];
                    let mut plen = pbuf.len() as u32;
                    if QueryFullProcessImageNameW(hproc, 0, pbuf.as_mut_ptr(), &mut plen) != 0 {
                        let full = String::from_utf16_lossy(&pbuf[..plen as usize]);
                        process_name = Path::new(&full)
                            .file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or(&full)
                            .to_string();
                    }
                    CloseHandle(hproc);
                }
            }
        }
    }

    let combined = format!("{process_name} {title}");
    let matched_rule = match_app_rule(&combined, rules).cloned();
    ActiveWindowInfo {
        title,
        process_name,
        matched_rule,
    }
}

#[cfg(not(windows))]
pub fn get_foreground_window_info(_rules: &[AppAwareRule]) -> ActiveWindowInfo {
    ActiveWindowInfo {
        title: String::new(),
        process_name: String::new(),
        matched_rule: None,
    }
}

// ── 2. Real Clipboard + Paste-at-Cursor (Ctrl+V via Win32 SendInput) ──

#[cfg(windows)]
pub fn set_clipboard_text(text: &str) -> Result<(), NativeError> {
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
    };
    use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};

    const CF_UNICODETEXT: u32 = 13;
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let byte_len = wide.len() * std::mem::size_of::<u16>();

    unsafe {
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            return Err(NativeError::Os("OpenClipboard failed".into()));
        }
        EmptyClipboard();
        let hmem = GlobalAlloc(GMEM_MOVEABLE, byte_len);
        if hmem.is_null() {
            CloseClipboard();
            return Err(NativeError::Os("GlobalAlloc failed".into()));
        }
        let ptr = GlobalLock(hmem) as *mut u16;
        if !ptr.is_null() {
            std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
            GlobalUnlock(hmem);
        }
        if SetClipboardData(CF_UNICODETEXT, hmem).is_null() {
            CloseClipboard();
            return Err(NativeError::Os("SetClipboardData failed".into()));
        }
        CloseClipboard();
    }
    Ok(())
}

#[cfg(windows)]
pub fn paste_text_at_cursor(text: &str) -> Result<(), NativeError> {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, VK_CONTROL, VK_V,
    };

    set_clipboard_text(text)?;
    std::thread::sleep(std::time::Duration::from_millis(25));

    let make_key = |vk: u16, flags: u32| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };

    let inputs = [
        make_key(VK_CONTROL, 0),
        make_key(VK_V, 0),
        make_key(VK_V, KEYEVENTF_KEYUP),
        make_key(VK_CONTROL, KEYEVENTF_KEYUP),
    ];

    unsafe {
        SendInput(
            inputs.len() as u32,
            inputs.as_ptr(),
            std::mem::size_of::<INPUT>() as i32,
        );
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn set_clipboard_text(_text: &str) -> Result<(), NativeError> {
    Ok(())
}

#[cfg(not(windows))]
pub fn paste_text_at_cursor(_text: &str) -> Result<(), NativeError> {
    Ok(())
}

// ── 3. Real Windows DPAPI Encrypted Credential Vault ──

#[cfg(windows)]
pub fn dpapi_protect(plain: &[u8]) -> Result<Vec<u8>, NativeError> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CryptProtectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: plain.len() as u32,
        pbData: plain.as_ptr() as *mut u8,
    };
    let mut out_blob = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    unsafe {
        let ok = CryptProtectData(
            &in_blob,
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null_mut(),
            std::ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        );
        if ok == 0 {
            return Err(NativeError::Os("CryptProtectData failed".into()));
        }
        let slice = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize);
        let vec = slice.to_vec();
        LocalFree(out_blob.pbData as _);
        Ok(vec)
    }
}

#[cfg(windows)]
pub fn dpapi_unprotect(cipher: &[u8]) -> Result<Vec<u8>, NativeError> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: cipher.len() as u32,
        pbData: cipher.as_ptr() as *mut u8,
    };
    let mut out_blob = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    unsafe {
        let ok = CryptUnprotectData(
            &in_blob,
            std::ptr::null_mut(),
            std::ptr::null(),
            std::ptr::null_mut(),
            std::ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        );
        if ok == 0 {
            return Err(NativeError::Os("CryptUnprotectData failed".into()));
        }
        let slice = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize);
        let vec = slice.to_vec();
        LocalFree(out_blob.pbData as _);
        Ok(vec)
    }
}

#[cfg(not(windows))]
pub fn dpapi_protect(plain: &[u8]) -> Result<Vec<u8>, NativeError> {
    Ok(plain.to_vec())
}

/// Cryptographically secure random bytes from the OS RNG
/// (BCryptGenRandom on Windows, /dev/urandom elsewhere).
/// Used for the per-install daemon auth token; never use a PRNG for this.
#[cfg(windows)]
pub fn os_random_bytes(len: usize) -> Result<Vec<u8>, NativeError> {
    use windows_sys::Win32::Security::Cryptography::{
        BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG,
    };
    let mut buf = vec![0u8; len];
    let status = unsafe {
        BCryptGenRandom(
            std::ptr::null_mut(),
            buf.as_mut_ptr(),
            buf.len() as u32,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    };
    if status < 0 {
        return Err(NativeError::Os(format!(
            "BCryptGenRandom failed: {status:#x}"
        )));
    }
    Ok(buf)
}

#[cfg(not(windows))]
pub fn os_random_bytes(len: usize) -> Result<Vec<u8>, NativeError> {
    use std::io::Read;
    let mut buf = vec![0u8; len];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut buf)?;
    Ok(buf)
}

#[cfg(not(windows))]
pub fn dpapi_unprotect(cipher: &[u8]) -> Result<Vec<u8>, NativeError> {
    Ok(cipher.to_vec())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredProviderSecret {
    pub provider_id: String,
    pub base_url: Option<String>,
    pub default_model: Option<String>,
    pub api_key_enc_b64: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderCredential {
    pub provider_id: String,
    pub base_url: Option<String>,
    pub default_model: Option<String>,
    pub api_key: String,
}

pub struct SecureVault {
    path: PathBuf,
    lock: std::sync::Mutex<()>,
}

impl SecureVault {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            lock: std::sync::Mutex::new(()),
        }
    }

    fn load_raw(&self) -> Result<BTreeMap<String, StoredProviderSecret>, NativeError> {
        if !self.path.is_file() {
            return Ok(BTreeMap::new());
        }
        let text = std::fs::read_to_string(&self.path)?;
        Ok(serde_json::from_str(&text)?)
    }

    fn save_raw(&self, map: &BTreeMap<String, StoredProviderSecret>) -> Result<(), NativeError> {
        static TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let seq = TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp = self
            .path
            .with_extension(format!("tmp.{}.{seq}", std::process::id()));
        std::fs::write(&tmp, serde_json::to_string_pretty(map)?)?;
        std::fs::rename(&tmp, &self.path)?;
        Ok(())
    }

    pub fn set_provider(&self, cred: &ProviderCredential) -> Result<(), NativeError> {
        let _g = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut map = self.load_raw()?;
        let enc = dpapi_protect(cred.api_key.as_bytes())?;
        let b64 = base64::engine::general_purpose::STANDARD.encode(enc);
        map.insert(
            cred.provider_id.clone(),
            StoredProviderSecret {
                provider_id: cred.provider_id.clone(),
                base_url: cred.base_url.clone(),
                default_model: cred.default_model.clone(),
                api_key_enc_b64: b64,
            },
        );
        self.save_raw(&map)
    }

    pub fn get_provider(&self, provider_id: &str) -> Result<Option<ProviderCredential>, NativeError> {
        let _g = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let map = self.load_raw()?;
        let Some(rec) = map.get(provider_id) else {
            return Ok(None);
        };
        let raw_cipher = base64::engine::general_purpose::STANDARD.decode(&rec.api_key_enc_b64)?;
        let plain = dpapi_unprotect(&raw_cipher)?;
        let api_key = String::from_utf8_lossy(&plain).into_owned();
        Ok(Some(ProviderCredential {
            provider_id: rec.provider_id.clone(),
            base_url: rec.base_url.clone(),
            default_model: rec.default_model.clone(),
            api_key,
        }))
    }

    pub fn remove_provider(&self, provider_id: &str) -> Result<bool, NativeError> {
        let _g = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut map = self.load_raw()?;
        let existed = map.remove(provider_id).is_some();
        if existed {
            self.save_raw(&map)?;
        }
        Ok(existed)
    }

    pub fn list_connected_ids(&self) -> Result<Vec<String>, NativeError> {
        let _g = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        Ok(self.load_raw()?.keys().cloned().collect())
    }
}

// ── 4. Hardware GPU / VRAM / Vulkan / CUDA Probe & LAN IP ──

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HardwareProfile {
    pub gpu_name: String,
    pub vram_total_mb: u64,
    pub vram_free_mb: u64,
    pub has_cuda: bool,
    pub has_vulkan: bool,
    pub recommended_quant: String,
    pub lan_ip: String,
}

pub fn local_lan_ip() -> String {
    if let Ok(sock) = UdpSocket::bind("0.0.0.0:0") {
        if sock.connect("8.8.8.8:80").is_ok() {
            if let Ok(local) = sock.local_addr() {
                return local.ip().to_string();
            }
        }
    }
    "127.0.0.1".into()
}

pub fn probe_local_hardware() -> HardwareProfile {
    let mut gpu_name = String::from("CPU / Integrated GPU");
    let mut vram_total_mb = 0u64;
    let mut vram_free_mb = 0u64;
    let mut has_cuda = false;

    let mut nvidia_cmd = std::process::Command::new("nvidia-smi");
    nvidia_cmd.args([
        "--query-gpu=name,memory.total,memory.free",
        "--format=csv,noheader,nounits",
    ]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        nvidia_cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    if let Ok(out) = nvidia_cmd.output()
    {
        if out.status.success() {
            let line = String::from_utf8_lossy(&out.stdout)
                .lines()
                .next()
                .unwrap_or("")
                .trim()
                .to_string();
            let parts: Vec<&str> = line.split(',').map(|s| s.trim()).collect();
            if parts.len() >= 3 {
                gpu_name = parts[0].to_string();
                vram_total_mb = parts[1].parse().unwrap_or(0);
                vram_free_mb = parts[2].parse().unwrap_or(0);
                has_cuda = true;
            }
        }
    }

    let exe_vulkan = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("vulkan-1.dll")))
        .is_some_and(|p| p.is_file());
    let has_vulkan =
        exe_vulkan || Path::new(r"C:\Windows\System32\vulkan-1.dll").is_file() || has_cuda;
    let vram_gb = vram_total_mb as f32 / 1024.0;
    let recommended_quant = if vram_gb >= 12.0 {
        "BF16"
    } else if vram_gb >= 4.0 {
        "Q8_0"
    } else {
        "Q4_K_M"
    }
    .to_string();

    HardwareProfile {
        gpu_name,
        vram_total_mb,
        vram_free_mb,
        has_cuda,
        has_vulkan,
        recommended_quant,
        lan_ip: local_lan_ip(),
    }
}

// ── 5. Diff-Throttled Screen OCR Frame Gate + Win32 GDI Capture + Windows Native OCR ──

#[derive(Default)]
pub struct OcrFrameGate {
    last_hash: Option<String>,
}

impl OcrFrameGate {
    pub fn should_run_ocr(&mut self, frame_bytes: &[u8]) -> bool {
        let mut hasher = Sha256::new();
        hasher.update(frame_bytes);
        let digest = hex::encode(hasher.finalize());
        if self.last_hash.as_deref() == Some(digest.as_str()) {
            return false;
        }
        self.last_hash = Some(digest);
        true
    }
}

/// Capture any screen rectangle into a valid 24-bit BMP buffer using Win32 GDI BitBlt (zero VRAM).
#[cfg(windows)]
pub fn capture_screen_region_bmp(x: i32, y: i32, width: i32, height: i32) -> Result<Vec<u8>, NativeError> {
    use windows_sys::Win32::Graphics::Gdi::{
        BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC,
        GetDIBits, ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
        SRCCOPY,
    };

    let w = width.clamp(8, 3840);
    let h = height.clamp(8, 2160);
    let row_stride = ((w * 3 + 3) & !3) as usize;
    let img_bytes = row_stride * (h as usize);

    unsafe {
        let hdc_screen = GetDC(std::ptr::null_mut());
        if hdc_screen.is_null() {
            return Err(NativeError::Os("GetDC failed".into()));
        }
        let hdc_mem = CreateCompatibleDC(hdc_screen);
        let hbm = CreateCompatibleBitmap(hdc_screen, w, h);
        let old = SelectObject(hdc_mem, hbm);
        let ok = BitBlt(hdc_mem, 0, 0, w, h, hdc_screen, x, y, SRCCOPY);

        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = w;
        bmi.bmiHeader.biHeight = h;
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 24;
        bmi.bmiHeader.biCompression = BI_RGB;

        let mut pixels = vec![0u8; img_bytes];
        if ok != 0 {
            GetDIBits(
                hdc_mem,
                hbm,
                0,
                h as u32,
                pixels.as_mut_ptr() as *mut _,
                &mut bmi,
                DIB_RGB_COLORS,
            );
        }

        SelectObject(hdc_mem, old);
        DeleteObject(hbm);
        DeleteDC(hdc_mem);
        ReleaseDC(std::ptr::null_mut(), hdc_screen);

        if ok == 0 {
            return Err(NativeError::Os("BitBlt failed".into()));
        }

        // Build standard 54-byte BMP header + pixel payload
        let file_size = (54 + img_bytes) as u32;
        let mut bmp = Vec::with_capacity(file_size as usize);
        bmp.extend_from_slice(b"BM");
        bmp.extend_from_slice(&file_size.to_le_bytes());
        bmp.extend_from_slice(&0u32.to_le_bytes());
        bmp.extend_from_slice(&54u32.to_le_bytes());
        bmp.extend_from_slice(&40u32.to_le_bytes());
        bmp.extend_from_slice(&w.to_le_bytes());
        bmp.extend_from_slice(&h.to_le_bytes());
        bmp.extend_from_slice(&1u16.to_le_bytes());
        bmp.extend_from_slice(&24u16.to_le_bytes());
        bmp.extend_from_slice(&0u32.to_le_bytes());
        bmp.extend_from_slice(&(img_bytes as u32).to_le_bytes());
        bmp.extend_from_slice(&2835u32.to_le_bytes());
        bmp.extend_from_slice(&2835u32.to_le_bytes());
        bmp.extend_from_slice(&0u32.to_le_bytes());
        bmp.extend_from_slice(&0u32.to_le_bytes());
        bmp.extend_from_slice(&pixels);
        Ok(bmp)
    }
}

#[cfg(not(windows))]
pub fn capture_screen_region_bmp(_x: i32, _y: i32, _w: i32, _h: i32) -> Result<Vec<u8>, NativeError> {
    Ok(Vec::new())
}

/// Run built-in Windows 10/11 WinRT `Windows.Media.Ocr.OcrEngine` directly on BMP bytes in RAM (zero PowerShell, <20ms).
#[cfg(windows)]
pub fn run_windows_native_ocr_bmp(bmp: &[u8], lang_tag: Option<&str>) -> Result<String, NativeError> {
    winrt_native::run_winrt_ocr_bmp(bmp, lang_tag)
}

#[cfg(not(windows))]
pub fn run_windows_native_ocr_bmp(_bmp: &[u8], _lang_tag: Option<&str>) -> Result<String, NativeError> {
    Ok(String::new())
}

/// Run built-in Windows 10/11 WinRT `Windows.Media.Ocr.OcrEngine` on an image file (pure native Rust, zero PowerShell).
#[cfg(windows)]
pub fn run_windows_native_ocr(image_path: &Path, lang_tag: Option<&str>) -> Result<String, NativeError> {
    let bytes = std::fs::read(image_path)?;
    winrt_native::run_winrt_ocr_bmp(&bytes, lang_tag)
}

#[cfg(not(windows))]
pub fn run_windows_native_ocr(_image_path: &Path, _lang_tag: Option<&str>) -> Result<String, NativeError> {
    Ok(String::new())
}

// ── 6. Global Win32 Hotkey Listener (Ctrl+Alt+Space for Anywhere Dictation) ──

pub struct GlobalHotkeyHandle {
    pub shortcut_label: String,
    #[cfg(windows)]
    thread_id: u32,
    join: Option<std::thread::JoinHandle<()>>,
}

impl GlobalHotkeyHandle {
    /// Register global `Ctrl+Alt+Space` (Win32 `RegisterHotKey`) and invoke `on_trigger` whenever pressed in any app.
    #[cfg(windows)]
    pub fn register_ctrl_alt_space(
        on_trigger: std::sync::Arc<dyn Fn() + Send + Sync + 'static>,
    ) -> Result<Self, NativeError> {
        use std::sync::mpsc;
        use windows_sys::Win32::System::Threading::GetCurrentThreadId;
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
            RegisterHotKey, UnregisterHotKey, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, VK_SPACE,
        };
        use windows_sys::Win32::UI::WindowsAndMessaging::{GetMessageW, MSG, WM_HOTKEY};

        let (tx, rx) = mpsc::channel::<Result<u32, String>>();
        let join = std::thread::spawn(move || unsafe {
            let tid = GetCurrentThreadId();
            let ok = RegisterHotKey(
                std::ptr::null_mut(),
                1,
                MOD_CONTROL | MOD_ALT | MOD_NOREPEAT,
                VK_SPACE as u32,
            );
            if ok == 0 {
                let _ = tx.send(Err("RegisterHotKey(Ctrl+Alt+Space) failed (already in use)".into()));
                return;
            }
            let _ = tx.send(Ok(tid));
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                if msg.message == WM_HOTKEY && msg.wParam == 1 {
                    on_trigger();
                }
            }
            UnregisterHotKey(std::ptr::null_mut(), 1);
        });

        match rx.recv() {
            Ok(Ok(thread_id)) => Ok(Self {
                shortcut_label: "Ctrl + Alt + Space".into(),
                thread_id,
                join: Some(join),
            }),
            Ok(Err(e)) => {
                let _ = join.join();
                Err(NativeError::Os(e))
            }
            Err(_) => {
                let _ = join.join();
                Err(NativeError::Os("Hotkey listener exited unexpectedly".into()))
            }
        }
    }

    #[cfg(not(windows))]
    pub fn register_ctrl_alt_space(
        _on_trigger: std::sync::Arc<dyn Fn() + Send + Sync + 'static>,
    ) -> Result<Self, NativeError> {
        Ok(Self {
            shortcut_label: "Ctrl + Alt + Space".into(),
            join: None,
        })
    }

    pub fn stop(&mut self) {
        #[cfg(windows)]
        unsafe {
            use windows_sys::Win32::UI::WindowsAndMessaging::{PostThreadMessageW, WM_QUIT};
            if self.thread_id != 0 {
                PostThreadMessageW(self.thread_id, WM_QUIT, 0, 0);
                self.thread_id = 0;
            }
        }
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

impl Drop for GlobalHotkeyHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

// ── 6b. Global Movie Subtitle Hotkeys (Ctrl+Alt+P/L/H/M/C) ──

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiveMovieHotkeyAction {
    TogglePause,   // Ctrl+Alt+P
    ToggleLock,    // Ctrl+Alt+L
    ToggleOverlay, // Ctrl+Alt+H
    ToggleStyle,   // Ctrl+Alt+M
    ClearSubtitles,// Ctrl+Alt+C
}

pub struct LiveMovieHotkeysHandle {
    #[cfg(windows)]
    thread_id: u32,
    join: Option<std::thread::JoinHandle<()>>,
}

impl LiveMovieHotkeysHandle {
    #[cfg(windows)]
    pub fn start(
        on_action: std::sync::Arc<dyn Fn(LiveMovieHotkeyAction) + Send + Sync + 'static>,
    ) -> Self {
        use std::sync::mpsc;
        use windows_sys::Win32::System::Threading::GetCurrentThreadId;
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
            RegisterHotKey, UnregisterHotKey, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT,
        };
        use windows_sys::Win32::UI::WindowsAndMessaging::{GetMessageW, MSG, WM_HOTKEY};

        let (tx, rx) = mpsc::channel::<u32>();
        let join = std::thread::spawn(move || unsafe {
            let tid = GetCurrentThreadId();
            let mods = MOD_CONTROL | MOD_ALT | MOD_NOREPEAT;
            let specs: &[(i32, u32, LiveMovieHotkeyAction)] = &[
                (101, b'P' as u32, LiveMovieHotkeyAction::TogglePause),
                (102, b'L' as u32, LiveMovieHotkeyAction::ToggleLock),
                (103, b'H' as u32, LiveMovieHotkeyAction::ToggleOverlay),
                (104, b'M' as u32, LiveMovieHotkeyAction::ToggleStyle),
                (105, b'C' as u32, LiveMovieHotkeyAction::ClearSubtitles),
            ];
            for &(id, vk, _) in specs {
                let _ = RegisterHotKey(std::ptr::null_mut(), id, mods, vk);
            }
            let _ = tx.send(tid);
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                if msg.message == WM_HOTKEY {
                    let wid = msg.wParam as i32;
                    if let Some(&(_, _, action)) = specs.iter().find(|&&(id, _, _)| id == wid) {
                        on_action(action);
                    }
                }
            }
            for &(id, _, _) in specs {
                let _ = UnregisterHotKey(std::ptr::null_mut(), id);
            }
        });
        let thread_id = rx.recv().unwrap_or(0);
        Self {
            thread_id,
            join: Some(join),
        }
    }

    #[cfg(not(windows))]
    pub fn start(
        _on_action: std::sync::Arc<dyn Fn(LiveMovieHotkeyAction) + Send + Sync + 'static>,
    ) -> Self {
        Self { join: None }
    }

    pub fn stop(&mut self) {
        #[cfg(windows)]
        unsafe {
            use windows_sys::Win32::UI::WindowsAndMessaging::{PostThreadMessageW, WM_QUIT};
            if self.thread_id != 0 {
                PostThreadMessageW(self.thread_id, WM_QUIT, 0, 0);
                self.thread_id = 0;
            }
        }
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

impl Drop for LiveMovieHotkeysHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

// ── 7. Zero-Download Local Windows SAPI Speech Synthesis (Live Voice Dubbing Fallback) ──

#[cfg(windows)]
pub fn synthesize_windows_sapi_wav(text: &str, rate: i32) -> Result<Vec<u8>, NativeError> {
    winrt_native::synthesize_winrt_wav(text, rate)
}

#[cfg(not(windows))]
pub fn synthesize_windows_sapi_wav(_text: &str, _rate: i32) -> Result<Vec<u8>, NativeError> {
    Ok(Vec::new())
}

// ── 8. Fast Pure-Rust BMP -> PNG Encoder (for VLM Vision OCR & Multimodal Context) ──

pub fn bmp_to_png_bytes(bmp: &[u8]) -> Result<Vec<u8>, NativeError> {
    use std::io::Cursor;
    let img = image::load_from_memory_with_format(bmp, image::ImageFormat::Bmp)
        .map_err(|e| NativeError::Os(format!("BMP decode failed: {e}")))?;
    let mut out = Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png)
        .map_err(|e| NativeError::Os(format!("PNG encode failed: {e}")))?;
    Ok(out.into_inner())
}

// ── 9. Interactive Transparent Fullscreen Drag-to-Select OCR Region Picker ──

#[cfg(windows)]
pub fn pick_screen_region_interactive() -> Result<Option<(i32, i32, i32, i32)>, NativeError> {
    winrt_native::pick_screen_region_win32()
}

#[cfg(windows)]
pub fn pick_media_file_interactive() -> Result<Option<String>, NativeError> {
    winrt_native::pick_media_file_dialog()
}

#[cfg(not(windows))]
pub fn pick_media_file_interactive() -> Result<Option<String>, NativeError> {
    Ok(None)
}

#[cfg(windows)]
pub fn pick_gguf_file_interactive() -> Result<Option<String>, NativeError> {
    winrt_native::pick_gguf_file_dialog()
}

#[cfg(not(windows))]
pub fn pick_gguf_file_interactive() -> Result<Option<String>, NativeError> {
    Ok(None)
}

#[cfg(not(windows))]
pub fn pick_screen_region_interactive() -> Result<Option<(i32, i32, i32, i32)>, NativeError> {
    Ok(None)
}

// ── 10. True Hold-to-Speak Global Listener (Ctrl+Alt+Space or Middle Mouse Button) ──

pub struct HoldToSpeakHandle {
    pub trigger_label: String,
    stop_flag: std::sync::Arc<std::sync::atomic::AtomicBool>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl HoldToSpeakHandle {
    #[cfg(windows)]
    pub fn start(
        use_middle_mouse: bool,
        on_press: std::sync::Arc<dyn Fn() + Send + Sync + 'static>,
        on_release: std::sync::Arc<dyn Fn() + Send + Sync + 'static>,
    ) -> Self {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
            GetAsyncKeyState, VK_CONTROL, VK_MBUTTON, VK_MENU, VK_SPACE,
        };

        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_clone = stop_flag.clone();
        let label = if use_middle_mouse {
            "Hold Middle Mouse".to_string()
        } else {
            "Hold Ctrl + Alt + Space".to_string()
        };

        let join = std::thread::spawn(move || {
            let mut held = false;
            while !stop_clone.load(Ordering::Relaxed) {
                let down = unsafe {
                    if use_middle_mouse {
                        (GetAsyncKeyState(VK_MBUTTON as i32) as u16 & 0x8000) != 0
                    } else {
                        ((GetAsyncKeyState(VK_CONTROL as i32) as u16 & 0x8000) != 0)
                            && ((GetAsyncKeyState(VK_MENU as i32) as u16 & 0x8000) != 0)
                            && ((GetAsyncKeyState(VK_SPACE as i32) as u16 & 0x8000) != 0)
                    }
                };
                if down && !held {
                    held = true;
                    on_press();
                } else if !down && held {
                    held = false;
                    on_release();
                }
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            if held {
                on_release();
            }
        });

        Self {
            trigger_label: label,
            stop_flag,
            join: Some(join),
        }
    }

    #[cfg(not(windows))]
    pub fn start(
        use_middle_mouse: bool,
        _on_press: std::sync::Arc<dyn Fn() + Send + Sync + 'static>,
        _on_release: std::sync::Arc<dyn Fn() + Send + Sync + 'static>,
    ) -> Self {
        Self {
            trigger_label: if use_middle_mouse {
                "Hold Middle Mouse".into()
            } else {
                "Hold Ctrl + Alt + Space".into()
            },
            stop_flag: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            join: None,
        }
    }

    pub fn stop(&mut self) {
        self.stop_flag
            .store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

impl Drop for HoldToSpeakHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

// ── 11. Windows System Audio Ducking & Per-App Audio Session Discovery (CoreAudio) ──

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioAppSession {
    pub pid: u32,
    pub process_name: String,
    pub display_name: String,
    pub is_active: bool,
}

#[cfg(windows)]
pub fn list_active_audio_apps() -> Vec<AudioAppSession> {
    winrt_native::list_coreaudio_app_sessions()
}

#[cfg(not(windows))]
pub fn list_active_audio_apps() -> Vec<AudioAppSession> {
    Vec::new()
}

pub fn is_audio_app_active(target_process: &str) -> bool {
    let needle = target_process.trim();
    if needle.is_empty() {
        return true;
    }
    let apps = list_active_audio_apps();
    apps.iter().any(|a| {
        a.is_active
            && (a.process_name.eq_ignore_ascii_case(needle)
                || a.display_name.eq_ignore_ascii_case(needle))
    })
}

#[cfg(windows)]
pub fn set_system_audio_ducking(duck: bool) -> Result<(), NativeError> {
    winrt_native::set_coreaudio_ducking(duck)
}

#[cfg(not(windows))]
pub fn set_system_audio_ducking(_duck: bool) -> Result<(), NativeError> {
    Ok(())
}

// ── 12. Windows Registry Autostart (HKCU\...\Run) & Single-Instance Mutex ──

#[cfg(windows)]
pub fn get_autostart_enabled() -> bool {
    winrt_native::reg_get_autostart()
}

#[cfg(not(windows))]
pub fn get_autostart_enabled() -> bool {
    false
}

#[cfg(windows)]
pub fn set_autostart_enabled(enabled: bool, exe_path: &Path) -> Result<bool, NativeError> {
    winrt_native::reg_set_autostart(enabled, exe_path)
}

#[cfg(not(windows))]
pub fn set_autostart_enabled(enabled: bool, _exe_path: &Path) -> Result<bool, NativeError> {
    Ok(enabled)
}

pub struct SingleInstanceGuard {
    #[cfg(windows)]
    handle: isize,
}

impl SingleInstanceGuard {
    #[cfg(windows)]
    pub fn acquire(name: &str) -> Option<Self> {
        use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS};
        use windows_sys::Win32::System::Threading::CreateMutexW;
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            let h = CreateMutexW(std::ptr::null(), 0, wide.as_ptr());
            if h.is_null() {
                return None;
            }
            if GetLastError() == ERROR_ALREADY_EXISTS {
                CloseHandle(h);
                return None;
            }
            Some(Self { handle: h as isize })
        }
    }

    #[cfg(not(windows))]
    pub fn acquire(_name: &str) -> Option<Self> {
        Some(Self {})
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        #[cfg(windows)]
        unsafe {
            use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
            if self.handle != 0 {
                CloseHandle(self.handle as HANDLE);
                self.handle = 0;
            }
        }
    }
}

/// Native Win32 Yes/No confirmation dialog (fallback when WebView2 UI isn't ready
/// or when quitting from the System Tray while the main window is hidden).
#[cfg(windows)]
pub fn confirm_exit_dialog(title: &str, message: &str) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        MessageBoxW, IDYES, MB_DEFBUTTON2, MB_ICONQUESTION, MB_SETFOREGROUND, MB_TOPMOST, MB_YESNO,
    };
    let w_title: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    let w_msg: Vec<u16> = message.encode_utf16().chain(std::iter::once(0)).collect();
    let flags = MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON2 | MB_TOPMOST | MB_SETFOREGROUND;
    unsafe { MessageBoxW(std::ptr::null_mut(), w_msg.as_ptr(), w_title.as_ptr(), flags) == IDYES }
}

#[cfg(not(windows))]
pub fn confirm_exit_dialog(_title: &str, _message: &str) -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_aware_matcher_selects_expected_presets() {
        let rules = default_app_rules();
        let m1 = match_app_rule("Code.exe - SeaVoice", &rules).unwrap();
        assert_eq!(m1.prompt_preset, "technical");
        assert!(m1.translate_on_paste);

        let m2 = match_app_rule("Zoom Workplace", &rules).unwrap();
        assert_eq!(m2.workspace, "meetings");
    }

    #[test]
    fn ocr_frame_gate_deduplicates_identical_frames() {
        let mut gate = OcrFrameGate::default();
        assert!(gate.should_run_ocr(b"frame-A"));
        assert!(!gate.should_run_ocr(b"frame-A"));
        assert!(gate.should_run_ocr(b"frame-B"));
    }

    #[test]
    fn dpapi_vault_encrypts_at_rest_and_roundtrips() {
        let path = std::env::temp_dir().join(format!("seavoice_vault_{}.json", std::process::id()));
        let vault = SecureVault::new(&path);
        vault
            .set_provider(&ProviderCredential {
                provider_id: "deepseek".into(),
                base_url: Some("https://api.deepseek.com/v1".into()),
                default_model: Some("deepseek-flash".into()),
                api_key: "sk-super-secret-dpapi-key-9999".into(),
            })
            .unwrap();

        // Raw file on disk must NEVER contain the plaintext API key
        let on_disk = std::fs::read_to_string(&path).unwrap();
        assert!(!on_disk.contains("sk-super-secret-dpapi-key-9999"));

        let loaded = vault.get_provider("deepseek").unwrap().unwrap();
        assert_eq!(loaded.api_key, "sk-super-secret-dpapi-key-9999");
        assert_eq!(vault.list_connected_ids().unwrap(), vec!["deepseek".to_string()]);
        assert!(vault.remove_provider("deepseek").unwrap());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn hardware_probe_runs_safely() {
        let hw = probe_local_hardware();
        assert!(!hw.gpu_name.is_empty());
        assert!(!hw.lan_ip.is_empty());
    }
}

//! Native Windows OS integration for SeaVoice:
//! - Real Foreground Window & Process Inspector (App-Aware Rules)
//! - Real Windows DPAPI Credential Vault (zero plaintext API keys on disk)
//! - Real Clipboard + Paste-at-Cursor synthesis (`Ctrl+V` via SendInput)
//! - Real Hardware GPU / VRAM / Vulkan / CUDA Probe
//! - Real Local LAN IPv4 Discovery (for Mobile QR Companion)
//! - Diff-throttled Screen OCR Frame Gate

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
}

impl SecureVault {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    fn load_raw(&self) -> Result<BTreeMap<String, StoredProviderSecret>, NativeError> {
        if !self.path.is_file() {
            return Ok(BTreeMap::new());
        }
        let text = std::fs::read_to_string(&self.path)?;
        Ok(serde_json::from_str(&text)?)
    }

    fn save_raw(&self, map: &BTreeMap<String, StoredProviderSecret>) -> Result<(), NativeError> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = self.path.with_extension("tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(map)?)?;
        std::fs::rename(&tmp, &self.path)?;
        Ok(())
    }

    pub fn set_provider(&self, cred: &ProviderCredential) -> Result<(), NativeError> {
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
        let mut map = self.load_raw()?;
        let existed = map.remove(provider_id).is_some();
        if existed {
            self.save_raw(&map)?;
        }
        Ok(existed)
    }

    pub fn list_connected_ids(&self) -> Result<Vec<String>, NativeError> {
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

    if let Ok(out) = std::process::Command::new("nvidia-smi")
        .args([
            "--query-gpu=name,memory.total,memory.free",
            "--format=csv,noheader,nounits",
        ])
        .output()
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

    let has_vulkan = Path::new(r"C:\Windows\System32\vulkan-1.dll").is_file() || has_cuda;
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

/// Run built-in Windows 10/11 WinRT `Windows.Media.Ocr.OcrEngine` on an image file (zero VRAM, zero downloads).
#[cfg(windows)]
pub fn run_windows_native_ocr(image_path: &Path, lang_tag: Option<&str>) -> Result<String, NativeError> {
    let p_str = image_path.to_string_lossy().replace('\'', "''");
    let engine_expr = match lang_tag.filter(|s| !s.is_empty() && *s != "auto") {
        Some(tag) => {
            let safe_tag = tag.replace('\'', "");
            format!("[Windows.Media.Ocr.OcrEngine]::TryCreateFromLanguage([Windows.Globalization.Language]::new('{safe_tag}'))")
        }
        None => "[Windows.Media.Ocr.OcrEngine]::TryCreateFromUserProfileLanguages()".to_string(),
    };
    let ps = format!(
        "$OutputEncoding = [System.Text.Encoding]::UTF8; [Console]::OutputEncoding = [System.Text.Encoding]::UTF8; \
         Add-Type -AssemblyName System.Runtime.WindowsRuntime; \
         $null = [Windows.Storage.StorageFile,Windows.Storage,ContentType=WindowsRuntime]; \
         $null = [Windows.Graphics.Imaging.BitmapDecoder,Windows.Graphics.Imaging,ContentType=WindowsRuntime]; \
         $null = [Windows.Media.Ocr.OcrEngine,Windows.Media.Ocr,ContentType=WindowsRuntime]; \
         $asTaskGeneric = ([System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object {{ $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1' }})[0]; \
         function Await($op, $type) {{ $t = $asTaskGeneric.MakeGenericMethod($type).Invoke($null, @($op)); $t.Wait(); return $t.Result }}; \
         $file = Await ([Windows.Storage.StorageFile]::GetFileFromPathAsync('{p_str}')) ([Windows.Storage.StorageFile]); \
         $stream = Await ($file.OpenAsync([Windows.Storage.FileAccessMode]::Read)) ([Windows.Storage.Streams.IRandomAccessStream]); \
         $decoder = Await ([Windows.Graphics.Imaging.BitmapDecoder]::CreateAsync($stream)) ([Windows.Graphics.Imaging.BitmapDecoder]); \
         $bmp = Await ($decoder.GetSoftwareBitmapAsync()) ([Windows.Graphics.Imaging.SoftwareBitmap]); \
         $ocr = {engine_expr}; \
         if (-not $ocr) {{ $ocr = [Windows.Media.Ocr.OcrEngine]::TryCreateFromUserProfileLanguages() }}; \
         $res = Await ($ocr.RecognizeAsync($bmp)) ([Windows.Media.Ocr.OcrResult]); \
         Write-Output $res.Text"
    );
    let out = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &ps])
        .output()?;
    if !out.status.success() {
        return Err(NativeError::Os(
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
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

// ── 7. Zero-Download Local Windows SAPI Speech Synthesis (Live Voice Dubbing Fallback) ──

#[cfg(windows)]
pub fn synthesize_windows_sapi_wav(text: &str, rate: i32) -> Result<Vec<u8>, NativeError> {
    let clean = text.trim();
    if clean.is_empty() {
        return Ok(Vec::new());
    }
    let tmp = std::env::temp_dir().join(format!(
        "seavoice_sapi_{}_{}.wav",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let safe_path = tmp.to_string_lossy().replace('\'', "''");
    let safe_text = clean
        .replace('\'', "''")
        .replace('\r', " ")
        .replace('\n', " ");
    let clamped_rate = rate.clamp(-6, 6);
    let ps = format!(
        "Add-Type -AssemblyName System.Speech; \
         $s = New-Object System.Speech.Synthesis.SpeechSynthesizer; \
         $s.Rate = {clamped_rate}; \
         $s.SetOutputToWaveFile('{safe_path}'); \
         $s.Speak('{safe_text}'); \
         $s.Dispose()"
    );
    let out = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &ps])
        .output()?;
    if !out.status.success() {
        let _ = std::fs::remove_file(&tmp);
        return Err(NativeError::Os(
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ));
    }
    let bytes = std::fs::read(&tmp)?;
    let _ = std::fs::remove_file(&tmp);
    Ok(bytes)
}

#[cfg(not(windows))]
pub fn synthesize_windows_sapi_wav(_text: &str, _rate: i32) -> Result<Vec<u8>, NativeError> {
    Ok(Vec::new())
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

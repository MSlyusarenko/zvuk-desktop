use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use windows::core::{w, Interface, BOOL, PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, LocalFree, ERROR_ALREADY_EXISTS, HANDLE, HLOCAL, HWND,
};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
    SetNamedSecurityInfoW, SDDL_REVISION_1, SE_FILE_OBJECT,
};
use windows::Win32::Security::{
    GetSecurityDescriptorDacl, GetTokenInformation, TokenUser, ACL, DACL_SECURITY_INFORMATION,
    PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, TOKEN_QUERY, TOKEN_USER,
};
use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, IPersistFile, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::ProcessStatus::K32EmptyWorkingSet;
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW,
    RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE,
    REG_SZ,
};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, GetCurrentProcess, OpenEventW, OpenProcess, OpenProcessToken,
    ProcessPowerThrottling, SetEvent, SetProcessInformation, WaitForSingleObject,
    EVENT_MODIFY_STATE, INFINITE, PROCESS_POWER_THROTTLING_CURRENT_VERSION,
    PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_STATE,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_INFORMATION, PROCESS_SET_QUOTA,
};
use windows::Win32::UI::Shell::{
    IShellLinkW, SetCurrentProcessExplicitAppUserModelID, ShellExecuteW, ShellLink,
};
use windows::Win32::UI::WindowsAndMessaging::{
    MessageBoxW, SetForegroundWindow, ShowWindow, IDYES, MB_ICONINFORMATION, MB_ICONQUESTION,
    MB_ICONWARNING, MB_OK, MB_YESNO, SW_RESTORE, SW_SHOWNORMAL,
};

pub const APP_USER_MODEL_ID: PCWSTR = w!("ZvukDesktop.UnofficialClient.1");
const SINGLE_INSTANCE_MUTEX: &str = "Local\\ZvukDesktop_SingleInstance_v1";
const WAKEUP_EVENT_NAME: &str = "Local\\ZvukDesktop_WakeupEvent_v1";
const RUN_REGISTRY_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const RUN_REGISTRY_VALUE: PCWSTR = w!("ZvukDesktop");

pub fn to_wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

pub fn path_to_wide(p: &Path) -> Vec<u16> {
    p.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
}

pub fn set_app_user_model_id() {
    unsafe {
        let _ = SetCurrentProcessExplicitAppUserModelID(APP_USER_MODEL_ID);
    }
}

/// Generates a per-process 128-bit unpredictable hex token used to hide the internal
/// Rust -> JS CustomEvent bridge from untrusted page scripts.
pub fn generate_session_bridge_token() -> String {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};

    let s1 = RandomState::new();
    let s2 = RandomState::new();
    let mut h1 = s1.build_hasher();
    let mut h2 = s2.build_hasher();
    h1.write_u32(std::process::id());
    h2.write_usize(&s1 as *const _ as usize);
    format!("{:016x}{:016x}", h1.finish(), h2.finish())
}

/// Restricts NTFS DACL permissions on `dir` strictly to:
/// - Current Windows user (`SID` from process token)
/// - `NT AUTHORITY\SYSTEM` (`SY`)
/// - `BUILTIN\Administrators` (`BA`)
/// Blocking inherited `Users` / `Authenticated Users` access on non-system drives (e.g. `E:\`).
pub fn lock_directory_acl_to_current_user(dir: &Path) {
    let Some(user_sid) = current_user_sid_string() else {
        return;
    };
    let sddl = format!("D:PAI(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;{user_sid})");
    let wide_sddl = to_wide(&sddl);
    let mut wide_path = path_to_wide(dir);

    unsafe {
        let mut sd = PSECURITY_DESCRIPTOR::default();
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(wide_sddl.as_ptr()),
            SDDL_REVISION_1,
            &mut sd,
            None,
        )
        .is_err()
        {
            return;
        }

        let mut dacl_present = BOOL::default();
        let mut dacl: *mut ACL = std::ptr::null_mut();
        let mut dacl_defaulted = BOOL::default();

        if GetSecurityDescriptorDacl(sd, &mut dacl_present, &mut dacl, &mut dacl_defaulted).is_ok()
            && dacl_present.as_bool()
        {
            let _ = SetNamedSecurityInfoW(
                PWSTR(wide_path.as_mut_ptr()),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                None,
                None,
                Some(dacl as *const ACL),
                None,
            );
        }

        let _ = LocalFree(Some(HLOCAL(sd.0)));
    }
}

fn current_user_sid_string() -> Option<String> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).ok()?;

        let mut needed = 0u32;
        let _ = GetTokenInformation(token, TokenUser, None, 0, &mut needed);
        if needed == 0 {
            let _ = CloseHandle(token);
            return None;
        }

        let mut buf = vec![0u8; needed as usize];
        let ok = GetTokenInformation(
            token,
            TokenUser,
            Some(buf.as_mut_ptr() as *mut core::ffi::c_void),
            needed,
            &mut needed,
        );
        let _ = CloseHandle(token);
        ok.ok()?;

        let token_user = &*(buf.as_ptr() as *const TOKEN_USER);
        let mut sid_pwstr = PWSTR::null();
        ConvertSidToStringSidW(token_user.User.Sid, &mut sid_pwstr).ok()?;
        let result = sid_pwstr.to_string().ok();
        let _ = LocalFree(Some(HLOCAL(sid_pwstr.0 as *mut core::ffi::c_void)));
        result
    }
}

/// Checks if Windows startup (`HKCU\Software\Microsoft\Windows\CurrentVersion\Run\ZvukDesktop`) is enabled.
pub fn is_autostart_enabled() -> bool {
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, RUN_REGISTRY_KEY, Some(0), KEY_READ, &mut hkey)
            .is_err()
        {
            return false;
        }
        let mut data_len = 0u32;
        let exists = RegQueryValueExW(
            hkey,
            RUN_REGISTRY_VALUE,
            None,
            None,
            None,
            Some(&mut data_len),
        )
        .is_ok()
            && data_len > 2;
        let _ = RegCloseKey(hkey);
        exists
    }
}

/// Enables or disables starting Zvuk Desktop minimized to tray on Windows login.
pub fn set_autostart_enabled(enable: bool) -> bool {
    unsafe {
        let mut hkey = HKEY::default();
        if RegCreateKeyExW(
            HKEY_CURRENT_USER,
            RUN_REGISTRY_KEY,
            Some(0),
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut hkey,
            None,
        )
        .is_err()
        {
            return false;
        }

        let ok = if enable {
            if let Ok(exe) = std::env::current_exe() {
                let cmd = format!("\"{}\" --minimized", exe.display());
                let wide = to_wide(&cmd);
                let bytes = std::slice::from_raw_parts(
                    wide.as_ptr() as *const u8,
                    wide.len() * std::mem::size_of::<u16>(),
                );
                RegSetValueExW(hkey, RUN_REGISTRY_VALUE, Some(0), REG_SZ, Some(bytes)).is_ok()
            } else {
                false
            }
        } else {
            let _ = RegDeleteValueW(hkey, RUN_REGISTRY_VALUE);
            true
        };

        let _ = RegCloseKey(hkey);
        ok
    }
}

/// Creates a Start Menu shortcut (`%APPDATA%\Microsoft\Windows\Start Menu\Programs\Zvuk Desktop.lnk`)
/// so the player appears cleanly in Windows Search (`Win` -> "Zvuk Desktop" / "Звук").
pub fn create_start_menu_shortcut() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let work_dir = exe
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let appdata = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .ok_or_else(|| "APPDATA not found".to_string())?;

    let programs_dir = appdata
        .join("Microsoft")
        .join("Windows")
        .join("Start Menu")
        .join("Programs");
    std::fs::create_dir_all(&programs_dir).map_err(|e| e.to_string())?;
    let lnk_path = programs_dir.join("Zvuk Desktop.lnk");

    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let shell_link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)
            .map_err(|e| format!("ShellLink COM error: {e}"))?;

        let exe_w = path_to_wide(&exe);
        let dir_w = path_to_wide(&work_dir);
        let desc_w = to_wide("Zvuk Desktop — Легковесный клиент для Звука (zvuk.com)");

        shell_link
            .SetPath(PCWSTR(exe_w.as_ptr()))
            .map_err(|e| e.to_string())?;
        shell_link
            .SetWorkingDirectory(PCWSTR(dir_w.as_ptr()))
            .map_err(|e| e.to_string())?;
        shell_link
            .SetDescription(PCWSTR(desc_w.as_ptr()))
            .map_err(|e| e.to_string())?;
        shell_link
            .SetIconLocation(PCWSTR(exe_w.as_ptr()), 0)
            .map_err(|e| e.to_string())?;

        let persist: IPersistFile = shell_link.cast().map_err(|e| e.to_string())?;
        let lnk_w = path_to_wide(&lnk_path);
        persist
            .Save(PCWSTR(lnk_w.as_ptr()), true)
            .map_err(|e| e.to_string())?;
    }

    Ok(lnk_path)
}

pub fn confirm_session_wipe_dialog() -> bool {
    let text = to_wide(
        "Вы действительно хотите выйти из аккаунта и полностью стереть все сохранённые куки, локальное хранилище и кэш сессии?",
    );
    let caption = to_wide("Zvuk Desktop — Сброс сессии");
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(text.as_ptr()),
            PCWSTR(caption.as_ptr()),
            MB_YESNO | MB_ICONQUESTION,
        ) == IDYES
    }
}

pub fn show_info_dialog(title: &str, message: &str) {
    let t = to_wide(title);
    let m = to_wide(message);
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(m.as_ptr()),
            PCWSTR(t.as_ptr()),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}

/// Holds the primary instance Named Mutex for the lifetime of the process.
pub struct SingleInstanceGuard {
    mutex_handle: HANDLE,
    wakeup_event: HANDLE,
}

unsafe impl Send for SingleInstanceGuard {}
unsafe impl Sync for SingleInstanceGuard {}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        unsafe {
            if !self.wakeup_event.is_invalid() {
                let _ = CloseHandle(self.wakeup_event);
            }
            if !self.mutex_handle.is_invalid() {
                let _ = CloseHandle(self.mutex_handle);
            }
        }
    }
}

impl SingleInstanceGuard {
    pub fn acquire_or_signal_existing() -> Option<Self> {
        let mutex_name = to_wide(SINGLE_INSTANCE_MUTEX);
        let event_name = to_wide(WAKEUP_EVENT_NAME);

        unsafe {
            let mutex = CreateMutexW(None, false, PCWSTR(mutex_name.as_ptr())).ok()?;
            if GetLastError() == ERROR_ALREADY_EXISTS {
                if let Ok(ev) = OpenEventW(EVENT_MODIFY_STATE, false, PCWSTR(event_name.as_ptr())) {
                    let _ = SetEvent(ev);
                    let _ = CloseHandle(ev);
                }
                let _ = CloseHandle(mutex);
                return None;
            }

            let wakeup_event =
                CreateEventW(None, false, false, PCWSTR(event_name.as_ptr())).unwrap_or_default();

            Some(Self {
                mutex_handle: mutex,
                wakeup_event,
            })
        }
    }

    pub fn spawn_wakeup_listener<F>(&self, mut on_wakeup: F)
    where
        F: FnMut() + Send + 'static,
    {
        let raw_handle = self.wakeup_event.0 as usize;
        if raw_handle == 0 {
            return;
        }
        std::thread::Builder::new()
            .name("zvuk-single-instance-listener".into())
            .spawn(move || {
                let ev = HANDLE(raw_handle as *mut core::ffi::c_void);
                loop {
                    let wait_res = unsafe { WaitForSingleObject(ev, INFINITE) };
                    if wait_res.0 == 0 {
                        on_wakeup();
                    } else {
                        break;
                    }
                }
            })
            .ok();
    }
}

pub fn get_free_disk_bytes(path: &Path) -> Option<u64> {
    let mut check_path = path.to_path_buf();
    while !check_path.exists() {
        if !check_path.pop() {
            return None;
        }
    }
    let wide = path_to_wide(&check_path);
    let mut free_available = 0u64;
    unsafe {
        GetDiskFreeSpaceExW(
            PCWSTR(wide.as_ptr()),
            Some(&mut free_available),
            None,
            None,
        )
        .ok()?;
    }
    Some(free_available)
}

pub fn apply_dark_titlebar(hwnd_raw: isize) {
    if hwnd_raw == 0 {
        return;
    }
    let hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);
    let dark: BOOL = true.into();
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark as *const BOOL as *const core::ffi::c_void,
            std::mem::size_of::<BOOL>() as u32,
        );
    }
}

pub fn focus_window(hwnd_raw: isize, is_minimized: bool) {
    if hwnd_raw == 0 {
        return;
    }
    let hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);
    unsafe {
        if is_minimized {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        let _ = SetForegroundWindow(hwnd);
    }
}

pub fn open_folder_in_explorer(dir: &Path) {
    let op = to_wide("explore");
    let target = path_to_wide(dir);
    unsafe {
        ShellExecuteW(
            None,
            PCWSTR(op.as_ptr()),
            PCWSTR(target.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

pub fn open_external_url(url: &str) {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return;
    }
    let op = to_wide("open");
    let target = to_wide(url);
    unsafe {
        ShellExecuteW(
            None,
            PCWSTR(op.as_ptr()),
            PCWSTR(target.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

pub fn prompt_missing_webview2_runtime() {
    let text = to_wide(
        "В системе не найден компонент Microsoft Edge WebView2 Runtime, необходимый для воспроизведения музыки и защищённых HiFi/FLAC потоков.\n\nОткрыть официальную страницу загрузки Microsoft WebView2?",
    );
    let caption = to_wide("Zvuk Desktop — Требуется WebView2 Runtime");
    unsafe {
        let ans = MessageBoxW(
            None,
            PCWSTR(text.as_ptr()),
            PCWSTR(caption.as_ptr()),
            MB_YESNO | MB_ICONWARNING,
        );
        if ans == IDYES {
            open_external_url("https://go.microsoft.com/fwlink/p/?LinkId=2124703");
        }
    }
}

pub fn collect_process_tree_pids(root_pid: u32) -> Vec<u32> {
    if root_pid == 0 {
        return Vec::new();
    }

    let mut pairs: Vec<(u32, u32)> = Vec::with_capacity(64);
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return vec![root_pid];
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if Process32FirstW(snap, &mut entry).is_ok() {
            loop {
                pairs.push((entry.th32ProcessID, entry.th32ParentProcessID));
                if Process32NextW(snap, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }

    let mut tree = vec![root_pid];
    let mut idx = 0;
    while idx < tree.len() {
        let current = tree[idx];
        for &(pid, ppid) in &pairs {
            if ppid == current && pid != 0 && !tree.contains(&pid) {
                tree.push(pid);
            }
        }
        idx += 1;
    }
    tree
}

pub fn trim_process_tree_working_set(root_pid: u32) {
    let mut pids = collect_process_tree_pids(root_pid);
    pids.push(std::process::id());

    for pid in pids {
        unsafe {
            if let Ok(proc) = OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SET_QUOTA,
                false,
                pid,
            ) {
                let _ = K32EmptyWorkingSet(proc);
                let _ = CloseHandle(proc);
            }
        }
    }
}

pub fn set_process_tree_eco_qos(root_pid: u32, enable: bool) {
    let pids = collect_process_tree_pids(root_pid);
    let state = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        StateMask: if enable {
            PROCESS_POWER_THROTTLING_EXECUTION_SPEED
        } else {
            0
        },
    };

    for pid in pids {
        unsafe {
            if let Ok(proc) = OpenProcess(PROCESS_SET_INFORMATION, false, pid) {
                let _ = SetProcessInformation(
                    proc,
                    ProcessPowerThrottling,
                    &state as *const _ as *const core::ffi::c_void,
                    std::mem::size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
                );
                let _ = CloseHandle(proc);
            }
        }
    }
}

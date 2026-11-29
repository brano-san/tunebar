use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, MAX_PATH};
use windows::Win32::Storage::EnhancedStorage::PKEY_AppUserModel_ID;
use windows::Win32::Storage::Packaging::Appx::GetApplicationUserModelId;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Com::StructuredStorage::{PropVariantClear, PropVariantToStringAlloc};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_core::{BOOL, HSTRING, PWSTR, w};

struct Candidate {
    hwnd: HWND,
    score: u32,
}

struct Search<'a> {
    aumid: &'a str,
    variants: Vec<String>,
    title: String,
    best: Option<Candidate>,
}

pub fn activate(aumid: &str, title: &str) {
    if aumid.is_empty() {
        return;
    }
    let mut s = Search { aumid, variants: variants(aumid), title: title.to_lowercase(), best: None };
    unsafe {
        let _ = EnumWindows(Some(enum_proc), LPARAM(&mut s as *mut Search as isize));
        if let Some(c) = s.best {
            if IsIconic(c.hwnd).as_bool() {
                let _ = ShowWindow(c.hwnd, SW_RESTORE);
            }
            let _ = SetForegroundWindow(c.hwnd);
        } else {
            let target = HSTRING::from(format!("shell:AppsFolder\\{aumid}"));
            ShellExecuteW(None, w!("open"), &target, None, None, SW_SHOWNORMAL);
        }
    }
}

fn variants(aumid: &str) -> Vec<String> {
    let lower = aumid.to_lowercase();
    let mut v: Vec<String> = lower
        .split(['.', '!', '\\', '/', '_'])
        .map(str::trim)
        .filter(|p| p.len() >= 3 && !matches!(*p, "exe" | "com" | "github" | "app"))
        .map(String::from)
        .collect();
    if lower.contains("msedge") || lower.contains("microsoftedge") {
        v.push("msedge".into());
    }
    if lower == "308046b0af4a39cb" {
        v.push("firefox".into());
    }
    v
}

unsafe extern "system" fn enum_proc(hwnd: HWND, lp: LPARAM) -> BOOL {
    let s = unsafe { &mut *(lp.0 as *mut Search) };
    unsafe { consider(s, hwnd) };
    BOOL(1)
}

unsafe fn consider(s: &mut Search, hwnd: HWND) {
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() || GetWindow(hwnd, GW_OWNER).is_ok_and(|o| !o.is_invalid()) {
            return;
        }
        let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        if ex & WS_EX_TOOLWINDOW.0 != 0 {
            return;
        }
        let mut buf = [0u16; 512];
        let n = InternalGetWindowText(hwnd, &mut buf);
        if n <= 0 {
            return;
        }
        let wtitle = String::from_utf16_lossy(&buf[..n as usize]).to_lowercase();

        let mut score = 0;
        if window_aumid(hwnd).is_some_and(|a| a.eq_ignore_ascii_case(s.aumid)) {
            score = 10;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if score == 0 && pid != 0 {
            if let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
                if process_aumid(h).is_some_and(|a| a.eq_ignore_ascii_case(s.aumid)) {
                    score = 10;
                } else if let Some(stem) = exe_stem(h) {
                    if s.variants.iter().any(|v| *v == stem) {
                        score = 5;
                    }
                }
                let _ = CloseHandle(h);
            }
        }
        if score == 0 {
            return;
        }
        if !s.title.is_empty() && s.title != "-" && wtitle.contains(&s.title) {
            score += 3;
        }
        if s.best.as_ref().is_none_or(|b| score > b.score) {
            s.best = Some(Candidate { hwnd, score });
        }
    }
}

unsafe fn window_aumid(hwnd: HWND) -> Option<String> {
    unsafe {
        let store: IPropertyStore = SHGetPropertyStoreForWindow(hwnd).ok()?;
        let mut v = store.GetValue(&PKEY_AppUserModel_ID).ok()?;
        let r = PropVariantToStringAlloc(&v).ok().map(|p| {
            let s = p.to_string().unwrap_or_default();
            CoTaskMemFree(Some(p.0 as _));
            s
        });
        let _ = PropVariantClear(&mut v);
        r.filter(|s| !s.is_empty())
    }
}

unsafe fn process_aumid(h: windows::Win32::Foundation::HANDLE) -> Option<String> {
    unsafe {
        let mut buf = [0u16; 256];
        let mut len = buf.len() as u32;
        if GetApplicationUserModelId(h, &mut len, Some(PWSTR(buf.as_mut_ptr()))).is_ok() {
            let end = buf.iter().position(|&c| c == 0).unwrap_or(0);
            return Some(String::from_utf16_lossy(&buf[..end]));
        }
        None
    }
}

unsafe fn exe_stem(h: windows::Win32::Foundation::HANDLE) -> Option<String> {
    unsafe {
        let mut buf = [0u16; MAX_PATH as usize * 2];
        let mut len = buf.len() as u32;
        QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).ok()?;
        let path = String::from_utf16_lossy(&buf[..len as usize]).to_lowercase();
        let file = path.rsplit('\\').next()?;
        Some(file.strip_suffix(".exe").unwrap_or(file).to_string())
    }
}

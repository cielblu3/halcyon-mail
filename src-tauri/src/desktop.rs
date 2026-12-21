//! Windows taskbar extras: the unread badge on the taskbar button and the jump list
//! (right-click the taskbar icon: New Message, Calendar, Contacts).

use tauri::{AppHandle, Emitter, Manager, State};

use crate::{AppState, CmdResult};

/// Command-line switches the jump list starts the app with.
pub const ACTIONS: [(&str, &str); 3] = [("--compose", "compose"), ("--calendar", "calendar"), ("--contacts", "contacts")];

/// What the taskbar jump list offers.
const JUMP_TASKS: [(&str, &str); 3] = [("New Message", "--compose"), ("Calendar", "--calendar"), ("Contacts", "--contacts")];

/// The action a jump-list task asked for, from the command line.
pub fn action_from_args<I: IntoIterator<Item = String>>(args: I) -> Option<&'static str> {
    let args: Vec<String> = args.into_iter().collect();
    ACTIONS.iter().find(|(flag, _)| args.iter().any(|a| a == flag)).map(|(_, a)| *a)
}

/// Hands an action to the window, now if it's listening, or when it next asks.
pub fn queue_action(app: &AppHandle, action: &'static str) {
    *app.state::<AppState>().pending_action.lock().unwrap() = Some(action.to_string());
    let _ = app.emit("app-action", ());
}

#[tauri::command]
pub fn take_pending_action(state: State<'_, AppState>) -> Option<String> {
    state.pending_action.lock().unwrap().take()
}

/// Shows (or clears, when `rgba` is empty) the small badge over the taskbar button.
/// The window draws the 32×32 picture itself, so it matches the app's look.
#[tauri::command]
pub fn set_taskbar_badge(app: AppHandle, rgba: Vec<u8>, size: u32) -> CmdResult<()> {
    let Some(w) = app.get_webview_window("main") else { return Ok(()) };
    #[cfg(windows)]
    {
        if rgba.is_empty() || size == 0 || rgba.len() != (size * size * 4) as usize {
            return w.set_overlay_icon(None).map_err(crate::err);
        }
        w.set_overlay_icon(Some(tauri::image::Image::new_owned(rgba, size, size))).map_err(crate::err)
    }
    #[cfg(not(windows))]
    {
        let _ = (w, rgba, size);
        Ok(())
    }
}

/// Gives the process the same AppUserModelID as its toasts and jump list, so Windows treats
/// them as one app. Must run before any window exists.
#[cfg(windows)]
pub fn set_app_id(id: &str) {
    use windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;
    use windows::core::HSTRING;
    unsafe {
        let _ = SetCurrentProcessExplicitAppUserModelID(&HSTRING::from(id));
    }
}

#[cfg(not(windows))]
pub fn set_app_id(_id: &str) {}

/// Builds the jump list's Tasks. Safe to repeat on every start.
#[cfg(windows)]
pub fn install_jump_list(id: &str) -> windows::core::Result<()> {
    use windows::Win32::Storage::EnhancedStorage::PKEY_Title;
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx};
    use windows::Win32::UI::Shell::Common::{IObjectArray, IObjectCollection};
    use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
    use windows::Win32::UI::Shell::{DestinationList, EnumerableObjectCollection, ICustomDestinationList, IShellLinkW, ShellLink};
    use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
    use windows::core::{HSTRING, Interface};

    let exe = std::env::current_exe().map_err(|_| windows::core::Error::from_thread())?;
    let exe = HSTRING::from(exe.as_os_str());
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let list: ICustomDestinationList = CoCreateInstance(&DestinationList, None, CLSCTX_INPROC_SERVER)?;
        list.SetAppID(&HSTRING::from(id))?;
        let mut max = 0u32;
        let _removed: IObjectArray = list.BeginList(&mut max)?;
        let tasks: IObjectCollection = CoCreateInstance(&EnumerableObjectCollection, None, CLSCTX_INPROC_SERVER)?;
        for (title, flag) in JUMP_TASKS {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            link.SetPath(&exe)?;
            link.SetArguments(&HSTRING::from(flag))?;
            link.SetIconLocation(&exe, 0)?;
            link.SetDescription(&HSTRING::from(title))?;
            let props: IPropertyStore = link.cast()?;
            props.SetValue(&PKEY_Title, &PROPVARIANT::from(title))?;
            props.Commit()?;
            tasks.AddObject(&link)?;
        }
        list.AddUserTasks(&tasks.cast::<IObjectArray>()?)?;
        list.CommitList()?;
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn install_jump_list(_id: &str) -> Result<(), ()> {
    let _ = JUMP_TASKS;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reads_jump_list_switches() {
        assert_eq!(action_from_args(["halcyon.exe".to_string(), "--compose".to_string()]), Some("compose"));
        assert_eq!(action_from_args(["halcyon.exe".to_string(), "--hidden".to_string()]), None);
    }
}

/// Puts text on the Windows clipboard (used by a notification's "Copy code" button).
#[cfg(windows)]
pub fn copy_text(text: &str) -> bool {
    use windows_sys::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
    use windows_sys::Win32::Foundation::GlobalFree;
    use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
    use windows_sys::Win32::System::Ole::CF_UNICODETEXT;
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        // The clipboard can be busy for a moment; try a few times.
        let mut opened = false;
        for _ in 0..10 {
            if OpenClipboard(std::ptr::null_mut()) != 0 {
                opened = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        if !opened {
            return false;
        }
        EmptyClipboard();
        let bytes = wide.len() * 2;
        let mem = GlobalAlloc(GMEM_MOVEABLE, bytes);
        let mut ok = false;
        if !mem.is_null() {
            let p = GlobalLock(mem) as *mut u16;
            if !p.is_null() {
                std::ptr::copy_nonoverlapping(wide.as_ptr(), p, wide.len());
                GlobalUnlock(mem);
                ok = !SetClipboardData(CF_UNICODETEXT as u32, mem).is_null();
            }
            if !ok {
                GlobalFree(mem);
            }
        }
        CloseClipboard();
        ok
    }
}

#[cfg(not(windows))]
#[allow(dead_code)]
pub fn copy_text(_text: &str) -> bool {
    false
}

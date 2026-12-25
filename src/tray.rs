//! Windows 托盘：点窗口的 X 只是收起来，从托盘图标可以再打开或退出。
//!
//! 托盘图标归一个看不见的窗口管，它和主窗口在同一个线程，共用一个消息循环。

use crate::i18n::t;
use futures_channel::mpsc::{UnboundedSender, unbounded};
use futures_util::StreamExt as _;
use gpui_kit::{App, Window};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::cell::{Cell, OnceCell};
use windows::{
    Win32::{
        Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM},
        System::{
            LibraryLoader::GetModuleHandleW,
            Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW},
        },
        UI::{
            Shell::{NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW, Shell_NotifyIconW},
            WindowsAndMessaging::*,
        },
    },
    core::{HSTRING, PCWSTR, w},
};

const CLASS: PCWSTR = w!("RoundtripTray");

// 发给托盘窗口的消息
const ADD: u32 = WM_APP + 1;
const NOTIFY: u32 = WM_APP + 2;
const OPEN: u32 = WM_APP + 3;
const HIDE: u32 = WM_APP + 4;
const MENU: u32 = WM_APP + 5;

struct Tray {
    window: HWND,
    main: HWND,
    black: HICON,
    white: HICON,
    /// 资源管理器重启后会广播这条消息，要重新添加图标。
    restarted: u32,
    shown: Cell<bool>,
    quit: UnboundedSender<()>,
}

thread_local! {
    static TRAY: OnceCell<&'static Tray> = const { OnceCell::new() };
}

fn tray() -> Option<&'static Tray> {
    TRAY.with(|tray| tray.get().copied())
}

/// 已经开着一个时让它显示出来，免得两个程序写同一份文件。
pub fn reveal_running() -> bool {
    unsafe {
        let Ok(window) = FindWindowW(CLASS, PCWSTR::null()) else { return false };
        let mut process = 0;
        GetWindowThreadProcessId(window, Some(&mut process));
        // 没有这一步，那边的窗口只会在任务栏闪一下
        let _ = AllowSetForegroundWindow(process);
        post(window, OPEN)
    }
}

/// 添加托盘图标，并把关闭窗口改成收起。图标加不上时，关闭窗口仍然是退出。
pub fn install(window: &Window, cx: &mut App) {
    let Ok(handle) = HasWindowHandle::window_handle(window) else { return };
    let RawWindowHandle::Win32(handle) = handle.as_raw() else { return };
    let (quit, mut asked) = unbounded();
    let Ok(tray) = create(HWND(handle.hwnd.get() as *mut _), quit) else { return };
    let tray: &'static Tray = Box::leak(Box::new(tray));
    TRAY.with(|slot| slot.set(tray).ok());
    post(tray.window, ADD);

    window.on_window_should_close(cx, |_, _| !hide());
    cx.on_app_quit(|_| {
        remove();
        async {}
    })
    .detach();
    cx.spawn(async move |cx| {
        if asked.next().await.is_some() {
            cx.update(|cx| cx.quit());
        }
    })
    .detach();
}

fn create(main: HWND, quit: UnboundedSender<()>) -> windows::core::Result<Tray> {
    unsafe {
        let instance = HINSTANCE::from(GetModuleHandleW(None)?);
        let class = WNDCLASSW { lpfnWndProc: Some(handle_message), hInstance: instance, lpszClassName: CLASS, ..Default::default() };
        RegisterClassW(&class);
        Ok(Tray {
            window: CreateWindowExW(WINDOW_EX_STYLE(0), CLASS, w!("Roundtrip"), WS_OVERLAPPED, 0, 0, 0, 0, None, None, Some(instance), None)?,
            main,
            black: CreateIconFromResourceEx(include_bytes!("../assets/tray.png"), true, 0x0003_0000, 0, 0, LR_DEFAULTCOLOR)?,
            white: CreateIconFromResourceEx(include_bytes!("../assets/tray-white.png"), true, 0x0003_0000, 0, 0, LR_DEFAULTCOLOR)?,
            restarted: RegisterWindowMessageW(w!("TaskbarCreated")),
            shown: Cell::new(false),
            quit,
        })
    }
}

/// 收起主窗口；没有托盘图标时返回 false，否则窗口就找不回来了。
///
/// 这里只发消息：界面库处理关闭的途中不能直接改窗口，会重入。
fn hide() -> bool {
    tray().is_some_and(|tray| tray.shown.get() && post(tray.window, HIDE))
}

/// 主窗口是不是最小化了。
pub fn minimized() -> bool {
    tray().is_some_and(|tray| unsafe { IsIconic(tray.main) }.as_bool())
}

fn remove() {
    if let Some(tray) = tray().filter(|tray| tray.shown.replace(false)) {
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &tray.data());
        }
    }
}

fn post(window: HWND, message: u32) -> bool {
    unsafe { PostMessageW(Some(window), message, WPARAM(0), LPARAM(0)).is_ok() }
}

// 任务栏跟随 Windows 系统模式，应用主题可以单独设置。
fn light_taskbar() -> bool {
    let mut light = 0u32;
    let mut size = size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("SystemUsesLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut light).cast()),
            Some(&mut size),
        )
    };
    status.is_ok() && light != 0
}

impl Tray {
    fn data(&self) -> NOTIFYICONDATAW {
        let mut data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.window,
            uID: 1,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: NOTIFY,
            hIcon: if light_taskbar() { self.black } else { self.white },
            ..Default::default()
        };
        for (to, from) in data.szTip.iter_mut().zip("Roundtrip".encode_utf16()) {
            *to = from;
        }
        data
    }

    fn add(&self) {
        let data = self.data();
        unsafe {
            // 换显示缩放时也会收到重新添加的广播，那时旧图标还在，重复添加会失败
            let _ = Shell_NotifyIconW(NIM_DELETE, &data);
            self.shown.set(Shell_NotifyIconW(NIM_ADD, &data).as_bool());
        }
    }

    fn open(&self) {
        unsafe {
            let _ = ShowWindow(self.main, if IsIconic(self.main).as_bool() { SW_RESTORE } else { SW_SHOW });
            let _ = SetForegroundWindow(self.main);
        }
    }

    fn menu(&self) -> windows::core::Result<()> {
        unsafe {
            let mut at = POINT::default();
            GetCursorPos(&mut at)?;
            let menu = CreatePopupMenu()?;
            AppendMenuW(menu, MF_STRING, 1, &HSTRING::from(&*t("打开 Roundtrip")))?;
            AppendMenuW(menu, MF_STRING, 2, &HSTRING::from(&*t("退出")))?;
            // 前后这两步是系统要求的，否则点别处时菜单不会消失
            let _ = SetForegroundWindow(self.window);
            let picked = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON, at.x, at.y, None, self.window, None);
            post(self.window, WM_NULL);
            DestroyMenu(menu)?;
            match picked.0 {
                1 => self.open(),
                2 => self.quit(),
                _ => {}
            }
            Ok(())
        }
    }

    fn quit(&self) {
        let _ = self.quit.unbounded_send(());
    }
}

unsafe extern "system" fn handle_message(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if let Some(tray) = tray() {
        match message {
            ADD => tray.add(),
            WM_SETTINGCHANGE | WM_THEMECHANGED if tray.shown.get() => unsafe {
                let _ = Shell_NotifyIconW(NIM_MODIFY, &tray.data());
                return DefWindowProcW(window, message, w, l);
            },
            _ if message == tray.restarted => tray.add(),
            NOTIFY => match l.0 as u32 {
                WM_LBUTTONUP => _ = post(window, OPEN),
                WM_RBUTTONUP => _ = post(window, MENU),
                _ => {}
            },
            OPEN => tray.open(),
            HIDE => _ = unsafe { ShowWindow(tray.main, SW_HIDE) },
            MENU => _ = tray.menu(),
            // 升级时安装程序会这样要求退出，只收起来的话文件换不掉
            WM_ENDSESSION if w.0 != 0 => tray.quit(),
            _ => return unsafe { DefWindowProcW(window, message, w, l) },
        }
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(window, message, w, l) }
}

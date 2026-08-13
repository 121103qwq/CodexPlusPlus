use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodexWallpaperStartRequest {
    pub project_path: String,
    #[serde(default)]
    pub wallpaper_engine_path: String,
    #[serde(default = "default_host_opacity")]
    pub host_opacity: u8,
    #[serde(default = "default_wallpaper_brightness")]
    pub wallpaper_brightness: u8,
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct CodexWallpaperStatus {
    pub state: String,
    pub detail: String,
    pub project_path: String,
    pub wallpaper_engine_path: String,
    pub target_title: String,
}

pub const fn default_host_opacity() -> u8 {
    235
}

pub const fn default_wallpaper_brightness() -> u8 {
    210
}

#[cfg(not(windows))]
pub fn start(_request: CodexWallpaperStartRequest) -> anyhow::Result<CodexWallpaperStatus> {
    anyhow::bail!("Codex Wallpaper 当前仅支持 Windows。")
}

#[cfg(not(windows))]
pub fn stop() -> anyhow::Result<CodexWallpaperStatus> {
    Ok(CodexWallpaperStatus {
        state: "unsupported".to_string(),
        detail: "Codex Wallpaper 当前仅支持 Windows。".to_string(),
        ..CodexWallpaperStatus::default()
    })
}

#[cfg(not(windows))]
pub fn status() -> CodexWallpaperStatus {
    CodexWallpaperStatus {
        state: "unsupported".to_string(),
        detail: "Codex Wallpaper 当前仅支持 Windows。".to_string(),
        ..CodexWallpaperStatus::default()
    }
}

#[cfg(windows)]
mod windows_impl {
    use super::*;
    use anyhow::{Context, anyhow};
    use std::ffi::OsStr;
    use std::os::windows::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{Arc, Mutex, OnceLock, mpsc};
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant};

    type Hwnd = isize;
    type Handle = isize;
    type Bool = i32;
    type Dword = u32;
    type Lparam = isize;

    const FALSE: Bool = 0;
    const GWL_EXSTYLE: i32 = -20;
    const WS_EX_LAYERED: isize = 0x0008_0000;
    const WS_EX_NOACTIVATE: isize = 0x0800_0000;
    const WS_EX_TOOLWINDOW: isize = 0x0000_0080;
    const WS_EX_TRANSPARENT: isize = 0x0000_0020;
    const LWA_ALPHA: Dword = 0x0000_0002;
    const SW_HIDE: i32 = 0;
    const SW_SHOWNOACTIVATE: i32 = 4;
    const SWP_NOACTIVATE: Dword = 0x0010;
    const SWP_SHOWWINDOW: Dword = 0x0040;
    const WM_CLOSE: Dword = 0x0010;
    const PROCESS_QUERY_LIMITED_INFORMATION: Dword = 0x1000;
    const CREATE_NO_WINDOW: Dword = 0x0800_0000;
    const WALLPAPER_WINDOW_TITLE_PREFIX: &str = "CodexWallpaperHost";
    static NEXT_WINDOW_ID: AtomicU64 = AtomicU64::new(1);

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Point {
        x: i32,
        y: i32,
    }

    type EnumWindowsProc = unsafe extern "system" fn(Hwnd, Lparam) -> Bool;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn EnumWindows(callback: EnumWindowsProc, data: Lparam) -> Bool;
        fn IsWindow(hwnd: Hwnd) -> Bool;
        fn IsWindowVisible(hwnd: Hwnd) -> Bool;
        fn IsIconic(hwnd: Hwnd) -> Bool;
        fn GetWindowTextW(hwnd: Hwnd, text: *mut u16, max_count: i32) -> i32;
        fn GetWindowThreadProcessId(hwnd: Hwnd, process_id: *mut Dword) -> Dword;
        fn GetWindowLongPtrW(hwnd: Hwnd, index: i32) -> isize;
        fn SetWindowLongPtrW(hwnd: Hwnd, index: i32, value: isize) -> isize;
        fn GetLayeredWindowAttributes(
            hwnd: Hwnd,
            color: *mut Dword,
            alpha: *mut u8,
            flags: *mut Dword,
        ) -> Bool;
        fn SetLayeredWindowAttributes(hwnd: Hwnd, color: Dword, alpha: u8, flags: Dword) -> Bool;
        fn GetClientRect(hwnd: Hwnd, rect: *mut Rect) -> Bool;
        fn ClientToScreen(hwnd: Hwnd, point: *mut Point) -> Bool;
        fn SetWindowPos(
            hwnd: Hwnd,
            insert_after: Hwnd,
            x: i32,
            y: i32,
            width: i32,
            height: i32,
            flags: Dword,
        ) -> Bool;
        fn ShowWindow(hwnd: Hwnd, command: i32) -> Bool;
        fn PostMessageW(hwnd: Hwnd, message: Dword, wparam: usize, lparam: isize) -> Bool;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn OpenProcess(access: Dword, inherit: Bool, process_id: Dword) -> Handle;
        fn QueryFullProcessImageNameW(
            process: Handle,
            flags: Dword,
            path: *mut u16,
            size: *mut Dword,
        ) -> Bool;
        fn CloseHandle(handle: Handle) -> Bool;
    }

    struct WallpaperRuntime {
        stop: Arc<AtomicBool>,
        worker: JoinHandle<()>,
    }

    fn runtime() -> &'static Mutex<Option<WallpaperRuntime>> {
        static RUNTIME: OnceLock<Mutex<Option<WallpaperRuntime>>> = OnceLock::new();
        RUNTIME.get_or_init(|| Mutex::new(None))
    }

    fn control_lock() -> &'static Mutex<()> {
        static CONTROL: OnceLock<Mutex<()>> = OnceLock::new();
        CONTROL.get_or_init(|| Mutex::new(()))
    }

    fn shared_status() -> &'static Mutex<CodexWallpaperStatus> {
        static STATUS: OnceLock<Mutex<CodexWallpaperStatus>> = OnceLock::new();
        STATUS.get_or_init(|| {
            Mutex::new(CodexWallpaperStatus {
                state: "stopped".to_string(),
                detail: "Codex Wallpaper 未运行。".to_string(),
                ..CodexWallpaperStatus::default()
            })
        })
    }

    pub fn status() -> CodexWallpaperStatus {
        shared_status()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub fn start(mut request: CodexWallpaperStartRequest) -> anyhow::Result<CodexWallpaperStatus> {
        let _control = control_lock()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        request.project_path = request.project_path.trim().to_string();
        request.wallpaper_engine_path = request.wallpaper_engine_path.trim().to_string();
        request.host_opacity = request.host_opacity.clamp(150, 255);
        request.wallpaper_brightness = request.wallpaper_brightness.clamp(20, 255);
        validate_project_path(Path::new(&request.project_path))?;
        stop_running_worker()?;

        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop);
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let worker = thread::Builder::new()
            .name("codex-wallpaper".to_string())
            .spawn(move || wallpaper_worker(request, worker_stop, ready_tx))
            .context("无法启动 Codex Wallpaper 工作线程")?;

        match ready_rx.recv_timeout(Duration::from_secs(15)) {
            Ok(Ok(status)) => {
                *runtime()
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) =
                    Some(WallpaperRuntime { stop, worker });
                Ok(status)
            }
            Ok(Err(error)) => {
                stop.store(true, Ordering::Release);
                let _ = worker.join();
                Err(anyhow!(error))
            }
            Err(_) => {
                stop.store(true, Ordering::Release);
                let _ = worker.join();
                anyhow::bail!("等待 Wallpaper Engine 壁纸窗口超时。")
            }
        }
    }

    pub fn stop() -> anyhow::Result<CodexWallpaperStatus> {
        let _control = control_lock()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        stop_running_worker()?;
        let stopped = CodexWallpaperStatus {
            state: "stopped".to_string(),
            detail: "Codex Wallpaper 已停止，Codex 窗口样式已恢复。".to_string(),
            ..CodexWallpaperStatus::default()
        };
        *shared_status()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = stopped.clone();
        Ok(stopped)
    }

    fn stop_running_worker() -> anyhow::Result<()> {
        let current = runtime()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(current) = current {
            current.stop.store(true, Ordering::Release);
            current
                .worker
                .join()
                .map_err(|_| anyhow!("Codex Wallpaper 工作线程异常退出"))?;
        }
        Ok(())
    }

    fn wallpaper_worker(
        request: CodexWallpaperStartRequest,
        stop: Arc<AtomicBool>,
        ready: mpsc::SyncSender<Result<CodexWallpaperStatus, String>>,
    ) {
        let result = prepare_wallpaper(&request, &stop);
        let Ok(mut guard) = result else {
            let message = result.err().unwrap().to_string();
            let failed = CodexWallpaperStatus {
                state: "failed".to_string(),
                detail: message.clone(),
                project_path: request.project_path,
                wallpaper_engine_path: request.wallpaper_engine_path,
                target_title: String::new(),
            };
            *shared_status()
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = failed;
            let _ = ready.send(Err(message));
            return;
        };

        let target_title = window_text(guard.target);
        let wallpaper_engine_path = guard.wallpaper_engine_path.to_string_lossy().to_string();
        let running = CodexWallpaperStatus {
            state: "running".to_string(),
            detail: "Wallpaper Engine 动态壁纸已显示在 Codex 窗口后方。".to_string(),
            project_path: request.project_path.clone(),
            wallpaper_engine_path: wallpaper_engine_path.clone(),
            target_title: target_title.clone(),
        };
        *shared_status()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = running.clone();
        if ready.send(Ok(running)).is_err() {
            return;
        }

        while !stop.load(Ordering::Acquire) {
            if !is_window(guard.target) || !is_window(guard.wallpaper) {
                break;
            }
            guard.sync();
            thread::sleep(Duration::from_millis(33));
        }

        let ended = if stop.load(Ordering::Acquire) {
            CodexWallpaperStatus {
                state: "stopped".to_string(),
                detail: "Codex Wallpaper 已停止，Codex 窗口样式已恢复。".to_string(),
                project_path: request.project_path,
                wallpaper_engine_path,
                target_title,
            }
        } else {
            CodexWallpaperStatus {
                state: "failed".to_string(),
                detail: "Codex 或 Wallpaper Engine 壁纸窗口已关闭，动态壁纸已停止。".to_string(),
                project_path: request.project_path,
                wallpaper_engine_path,
                target_title,
            }
        };
        drop(guard);
        *shared_status()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = ended;
    }

    struct RestoreGuard {
        target: Hwnd,
        wallpaper: Hwnd,
        original_target_ex: isize,
        original_target_layered: Option<LayeredAttributes>,
        wallpaper_engine_path: PathBuf,
    }

    #[derive(Clone, Copy)]
    struct LayeredAttributes {
        color: Dword,
        alpha: u8,
        flags: Dword,
    }

    impl RestoreGuard {
        fn sync(&mut self) {
            unsafe {
                if IsIconic(self.target) != FALSE || IsWindowVisible(self.target) == FALSE {
                    ShowWindow(self.wallpaper, SW_HIDE);
                    return;
                }
                let Some(rect) = client_rect_on_screen(self.target) else {
                    return;
                };
                ShowWindow(self.wallpaper, SW_SHOWNOACTIVATE);
                SetWindowPos(
                    self.wallpaper,
                    self.target,
                    rect.left,
                    rect.top,
                    rect.right - rect.left,
                    rect.bottom - rect.top,
                    SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
            }
        }
    }

    impl Drop for RestoreGuard {
        fn drop(&mut self) {
            unsafe {
                if is_window(self.target) {
                    SetWindowLongPtrW(self.target, GWL_EXSTYLE, self.original_target_ex);
                    if let Some(layered) = self.original_target_layered {
                        SetLayeredWindowAttributes(
                            self.target,
                            layered.color,
                            layered.alpha,
                            layered.flags,
                        );
                    }
                }
                if is_window(self.wallpaper) {
                    PostMessageW(self.wallpaper, WM_CLOSE, 0, 0);
                }
            }
        }
    }

    fn prepare_wallpaper(
        request: &CodexWallpaperStartRequest,
        stop: &AtomicBool,
    ) -> anyhow::Result<RestoreGuard> {
        let target = find_codex_window().context("没有找到正在运行的 Codex 桌面窗口")?;
        let wallpaper_engine_path = resolve_wallpaper_engine(&request.wallpaper_engine_path)
            .context("没有找到 Wallpaper Engine，请在界面中指定 wallpaper64.exe")?;
        let wallpaper_window_title = unique_wallpaper_window_title();
        Command::new(&wallpaper_engine_path)
            .args([
                "-control",
                "openWallpaper",
                "-file",
                request.project_path.as_str(),
                "-playInWindow",
                wallpaper_window_title.as_str(),
                "-borderless",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .context("无法调用 Wallpaper Engine 打开壁纸")?;

        let deadline = Instant::now() + Duration::from_secs(12);
        let wallpaper = loop {
            if stop.load(Ordering::Acquire) {
                anyhow::bail!("Codex Wallpaper 启动已取消");
            }
            if let Some(window) = find_window_by_title(&wallpaper_window_title) {
                break window;
            }
            if Instant::now() >= deadline {
                anyhow::bail!("Wallpaper Engine 没有创建壁纸窗口，请确认 project.json 可用");
            }
            thread::sleep(Duration::from_millis(150));
        };

        unsafe {
            let original_target_ex = GetWindowLongPtrW(target, GWL_EXSTYLE);
            let original_target_layered = original_layered_attributes(target, original_target_ex);
            let mut guard = RestoreGuard {
                target,
                wallpaper,
                original_target_ex,
                original_target_layered,
                wallpaper_engine_path,
            };
            if original_target_ex & WS_EX_LAYERED != 0 && guard.original_target_layered.is_none() {
                anyhow::bail!("无法读取 Codex 原有透明度，已取消以避免破坏窗口样式");
            }
            SetWindowLongPtrW(target, GWL_EXSTYLE, original_target_ex | WS_EX_LAYERED);
            if SetLayeredWindowAttributes(target, 0, request.host_opacity, LWA_ALPHA) == FALSE {
                anyhow::bail!("无法设置 Codex 窗口透明度");
            }
            let wall_ex = GetWindowLongPtrW(wallpaper, GWL_EXSTYLE);
            SetWindowLongPtrW(
                wallpaper,
                GWL_EXSTYLE,
                wall_ex | WS_EX_LAYERED | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT,
            );
            if SetLayeredWindowAttributes(wallpaper, 0, request.wallpaper_brightness, LWA_ALPHA)
                == FALSE
            {
                anyhow::bail!("无法设置 Wallpaper Engine 壁纸亮度");
            }
            guard.sync();
            Ok(guard)
        }
    }

    unsafe fn original_layered_attributes(
        target: Hwnd,
        original_target_ex: isize,
    ) -> Option<LayeredAttributes> {
        unsafe {
            if original_target_ex & WS_EX_LAYERED == 0 {
                return None;
            }
            let mut color = 0;
            let mut alpha = 255;
            let mut flags = 0;
            if GetLayeredWindowAttributes(target, &mut color, &mut alpha, &mut flags) == FALSE {
                return None;
            }
            Some(LayeredAttributes {
                color,
                alpha,
                flags,
            })
        }
    }

    fn unique_wallpaper_window_title() -> String {
        let nonce = NEXT_WINDOW_ID.fetch_add(1, Ordering::Relaxed);
        format!(
            "{WALLPAPER_WINDOW_TITLE_PREFIX}-{}-{nonce}",
            std::process::id()
        )
    }

    fn validate_project_path(path: &Path) -> anyhow::Result<()> {
        if path.file_name().and_then(OsStr::to_str) != Some("project.json") {
            anyhow::bail!("请选择 Wallpaper Engine 壁纸目录中的 project.json");
        }
        if !path.is_file() {
            anyhow::bail!("Wallpaper Engine project.json 不存在：{}", path.display());
        }
        Ok(())
    }

    fn resolve_wallpaper_engine(configured: &str) -> Option<PathBuf> {
        let configured = PathBuf::from(configured.trim());
        if is_wallpaper_engine_binary(&configured) {
            return Some(configured);
        }
        let mut candidates = Vec::new();
        if let Some(program_files_x86) = std::env::var_os("ProgramFiles(x86)") {
            candidates.push(
                PathBuf::from(program_files_x86)
                    .join("Steam/steamapps/common/wallpaper_engine/wallpaper64.exe"),
            );
        }
        if let Some(program_files) = std::env::var_os("ProgramFiles") {
            candidates.push(
                PathBuf::from(program_files)
                    .join("Steam/steamapps/common/wallpaper_engine/wallpaper64.exe"),
            );
        }
        registry_steam_path().map(|root| {
            candidates.push(root.join("steamapps/common/wallpaper_engine/wallpaper64.exe"));
        });
        candidates
            .into_iter()
            .find(|path| is_wallpaper_engine_binary(path))
    }

    fn is_wallpaper_engine_binary(path: &Path) -> bool {
        path.is_file()
            && path
                .file_name()
                .and_then(OsStr::to_str)
                .is_some_and(|name| name.eq_ignore_ascii_case("wallpaper64.exe"))
    }

    fn registry_steam_path() -> Option<PathBuf> {
        let output = Command::new("reg.exe")
            .args(["query", r"HKCU\Software\Valve\Steam", "/v", "SteamPath"])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .find_map(|line| line.split_once("REG_SZ").map(|(_, value)| value.trim()))
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    }

    fn find_codex_window() -> Option<Hwnd> {
        let mut search = WindowSearch::default();
        unsafe {
            EnumWindows(
                find_codex_callback,
                &mut search as *mut WindowSearch as Lparam,
            );
        }
        (search.best != 0).then_some(search.best)
    }

    fn find_window_by_title(title: &str) -> Option<Hwnd> {
        let mut search = TitleSearch {
            title: title.to_string(),
            found: 0,
        };
        unsafe {
            EnumWindows(
                find_title_callback,
                &mut search as *mut TitleSearch as Lparam,
            );
        }
        (search.found != 0).then_some(search.found)
    }

    #[derive(Default)]
    struct WindowSearch {
        best: Hwnd,
        best_area: i64,
    }

    struct TitleSearch {
        title: String,
        found: Hwnd,
    }

    unsafe extern "system" fn find_codex_callback(hwnd: Hwnd, data: Lparam) -> Bool {
        unsafe {
            if IsWindowVisible(hwnd) == FALSE {
                return 1;
            }
            let exe = process_executable(hwnd)
                .and_then(|path| {
                    path.file_name()
                        .map(|name| name.to_string_lossy().to_string())
                })
                .unwrap_or_default()
                .to_ascii_lowercase();
            if !matches!(exe.as_str(), "codex.exe" | "chatgpt.exe") {
                return 1;
            }
            let mut rect = Rect::default();
            if GetClientRect(hwnd, &mut rect) == FALSE {
                return 1;
            }
            let area = i64::from(rect.right - rect.left) * i64::from(rect.bottom - rect.top);
            let search = &mut *(data as *mut WindowSearch);
            if area > search.best_area {
                search.best = hwnd;
                search.best_area = area;
            }
            1
        }
    }

    unsafe extern "system" fn find_title_callback(hwnd: Hwnd, data: Lparam) -> Bool {
        unsafe {
            let search = &mut *(data as *mut TitleSearch);
            if window_text(hwnd) == search.title {
                search.found = hwnd;
                return 0;
            }
            1
        }
    }

    fn process_executable(hwnd: Hwnd) -> Option<PathBuf> {
        unsafe {
            let mut process_id = 0;
            GetWindowThreadProcessId(hwnd, &mut process_id);
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, process_id);
            if process == 0 {
                return None;
            }
            let mut buffer = vec![0_u16; 1024];
            let mut size = buffer.len() as u32;
            let success = QueryFullProcessImageNameW(process, 0, buffer.as_mut_ptr(), &mut size);
            CloseHandle(process);
            (success != FALSE)
                .then(|| PathBuf::from(String::from_utf16_lossy(&buffer[..size as usize])))
        }
    }

    fn window_text(hwnd: Hwnd) -> String {
        unsafe {
            let mut text = vec![0_u16; 512];
            let length = GetWindowTextW(hwnd, text.as_mut_ptr(), text.len() as i32);
            if length <= 0 {
                String::new()
            } else {
                String::from_utf16_lossy(&text[..length as usize])
            }
        }
    }

    fn is_window(hwnd: Hwnd) -> bool {
        unsafe { IsWindow(hwnd) != FALSE }
    }

    unsafe fn client_rect_on_screen(hwnd: Hwnd) -> Option<Rect> {
        unsafe {
            let mut rect = Rect::default();
            if GetClientRect(hwnd, &mut rect) == FALSE {
                return None;
            }
            let mut origin = Point::default();
            if ClientToScreen(hwnd, &mut origin) == FALSE {
                return None;
            }
            Some(Rect {
                left: origin.x,
                top: origin.y,
                right: origin.x + rect.right - rect.left,
                bottom: origin.y + rect.bottom - rect.top,
            })
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn project_path_must_point_to_project_json() {
            let temp = tempfile::tempdir().unwrap();
            let valid = temp.path().join("project.json");
            std::fs::write(&valid, "{}").unwrap();

            assert!(validate_project_path(&valid).is_ok());
            assert!(validate_project_path(&temp.path().join("wallpaper.json")).is_err());
        }

        #[test]
        fn explicit_wallpaper_engine_path_requires_wallpaper64_exe() {
            let temp = tempfile::tempdir().unwrap();
            let valid = temp.path().join("wallpaper64.exe");
            let unrelated = temp.path().join("other.exe");
            std::fs::write(&valid, []).unwrap();
            std::fs::write(&unrelated, []).unwrap();

            assert!(is_wallpaper_engine_binary(&valid));
            assert!(!is_wallpaper_engine_binary(&unrelated));
        }

        #[test]
        fn wallpaper_window_titles_are_scoped_to_each_launch() {
            let first = unique_wallpaper_window_title();
            let second = unique_wallpaper_window_title();

            assert_ne!(first, second);
            assert!(first.starts_with(WALLPAPER_WINDOW_TITLE_PREFIX));
        }
    }
}

#[cfg(windows)]
pub use windows_impl::{start, status, stop};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_request_uses_safe_default_opacity_values() {
        let request: CodexWallpaperStartRequest =
            serde_json::from_str(r#"{"projectPath":"C:\\wallpaper\\project.json"}"#).unwrap();

        assert_eq!(request.host_opacity, default_host_opacity());
        assert_eq!(request.wallpaper_brightness, default_wallpaper_brightness());
        assert!(request.wallpaper_engine_path.is_empty());
    }
}

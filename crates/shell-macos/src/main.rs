//! x1-browser macOS 壳：AppKit + CEF 原生窗口模式（GPU 加速）。
//! 多进程分流与主循环沿用 cef-rs cefsimple 官方模式：
//! LibraryLoader 加载 framework → NSApplication 子类（CrAppProtocol）→
//! execute_process 分流 → initialize → run_message_loop。

#[cfg(target_os = "macos")]
mod app;
#[cfg(target_os = "macos")]
mod bridge;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
mod settings;
#[cfg(target_os = "macos")]
mod shell;
#[cfg(target_os = "macos")]
mod tabbar;

#[cfg(target_os = "macos")]
fn main() {
    use cef::*;

    // 加载 CEF framework（相对可执行文件；.app 内由 bundle 放置）
    let _library = {
        let loader = library_loader::LibraryLoader::new(&std::env::current_exe().unwrap(), false);
        assert!(loader.load(), "CEF framework 加载失败");
        loader
    };
    let _ = api_hash(sys::CEF_API_VERSION_LAST, 0);

    let args = args::Args::new();
    let Some(cmd_line) = args.as_cmd_line() else {
        eprintln!("failed to parse command line");
        std::process::exit(1);
    };

    // 多进程分流：renderer/gpu/utility 子进程直接退出
    let is_browser_process = cmd_line.has_switch(Some(&CefString::from("type"))) != 1;
    let code = execute_process(Some(args.as_main_args()), None, std::ptr::null_mut());
    if !is_browser_process {
        if code >= 0 {
            return;
        }
        eprintln!("subprocess failed: {code}");
        std::process::exit(1);
    }

    // NSApplication 子类必须先于任何 NSApp 访问
    mac::setup_application();

    let initial_url = std::env::args()
        .skip(1)
        .find(|a| !a.starts_with('-'))
        .unwrap_or_else(|| lite_core::url::START_URL.to_string());

    // 缓存路径：隐私模式（默认）= 每次启动唯一临时目录，退出删除；
    // disk 模式 = ~/Library/Caches/X1Browser-cef（保留登录态）
    let prefs = lite_core::prefs::Prefs::load();
    let tmp_cache = std::env::temp_dir().join(format!("X1Browser-cef-{}", std::process::id()));
    let (cache, using_memory) = if prefs.cache_backend == "memory" {
        // 隐私模式：先清理上次异常退出（强杀）残留的临时缓存——正常退出
        // 走 main 末尾清理，但 pkill/强制退出不会执行，启动时统一清旧残留
        if let Some(parent) = tmp_cache.parent() {
            if let Ok(rd) = std::fs::read_dir(parent) {
                for e in rd.flatten() {
                    if e.file_name().to_string_lossy().starts_with("X1Browser-cef-") {
                        let _ = std::fs::remove_dir_all(e.path());
                    }
                }
            }
        }
        (tmp_cache.to_string_lossy().to_string(), true)
    } else {
        (lite_core::paths::cache_dir().to_string_lossy().to_string(), false)
    };
    let _ = std::fs::create_dir_all(&cache);

    let settings = Settings {
        no_sandbox: 1,
        windowless_rendering_enabled: 0, // 原生窗口模式（非 OSR）
        cache_path: CefString::from(cache.as_str()),
        root_cache_path: CefString::from(cache.as_str()),
        log_severity: LogSeverity::WARNING,
        ..Default::default()
    };

    // delegate 先于 initialize：on_context_initialized 建窗时工具栏 target 需已就绪
    let _delegate = mac::setup_app_delegate();

    let mut app = app::LiteApp::new(initial_url);
    if initialize(
        Some(args.as_main_args()),
        Some(&settings),
        Some(&mut app),
        std::ptr::null_mut(),
    ) != 1
    {
        eprintln!("failed to initialize CEF");
        std::process::exit(1);
    }
    // on_context_initialized 已同步触发：主窗口与首个标签就绪
    shell::wire_targets();

    run_message_loop();
    shutdown();

    // 隐私模式：删除本次临时缓存（网址零落盘残留）
    if using_memory {
        let _ = std::fs::remove_dir_all(&tmp_cache);
    }
}

#[cfg(not(target_os = "macos"))]
fn main() {}
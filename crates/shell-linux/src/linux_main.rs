//! Linux 壳主流程（原 main.rs 主体，机械迁出；crate 根见 main.rs）。

use cef::*;
use lite_core::cache::cache_evict;

fn main() {
    // CEF API 版本校验（必须在其他 CEF 调用前）
    let _ = api_hash(sys::CEF_API_VERSION_LAST, 0);

    let args = args::Args::new();
    let Some(cmd_line) = args.as_cmd_line() else {
        eprintln!("failed to parse command line");
        std::process::exit(1);
    };

    // ---- 多进程分流：CEF 子进程（renderer/gpu/utility）从这里直接退出 ----
    let is_browser_process = cmd_line.has_switch(Some(&CefString::from("type"))) != 1;
    let code = execute_process(Some(args.as_main_args()), None, std::ptr::null_mut());
    if !is_browser_process {
        if code >= 0 {
            return; // 子进程正常工作完毕
        }
        eprintln!("subprocess failed: {code}");
        std::process::exit(1);
    }
    assert_eq!(code, -1, "browser process must return -1 from execute_process");

    // ---- 以下仅浏览器主进程执行 ----
    // X11 后端（CEF Linux 以 X11 子窗口嵌入，Wayland 会话经 XWayland）
    std::env::set_var("GDK_BACKEND", "x11");

    if gtk::init().is_err() {
        eprintln!("failed to initialize GTK");
        std::process::exit(1);
    }
    // DISPLAY 保持有效：CEF 走 --ozone-platform=x11 建立独立 X 连接（同 cefsimple），
    // 其 renderer 的输入栈可用（headless ozone 无输入栈，键盘注入无效，已实测）。

    // 初始 URL：进程参数中第一个非 switch 项，否则内置起始页
    let initial_url = std::env::args()
        .skip(1)
        .find(|a| !a.starts_with('-'))
        .unwrap_or_else(|| crate::shell::START_URL.to_string());

    // ---- CEF 全局设置：缓存路径决策（隐私模式 = /dev/shm，网址零落盘）----
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
    let uid = std::os::unix::fs::MetadataExt::uid(
        &std::fs::metadata("/dev/shm").unwrap_or_else(|_| std::fs::metadata(".").unwrap()),
    );
    let disk_cache = format!("{home}/.cache/X1Browser-cef");
    let prefs0 = crate::shell::Prefs::load();
    let (cache, using_memory) = if prefs0.cache_backend == "memory" {
        let shm = format!("/dev/shm/X1Browser-cef-{uid}");
        // shm 剩余空间不足配额的 90% → 本次降级磁盘（下次启动可再试）
        if shm_avail_bytes() < (prefs0.cache_quota_mb as u64 * 1048576) * 9 / 10 {
            eprintln!("[cache] /dev/shm 空间不足配额，本次降级磁盘缓存");
            (disk_cache.clone(), false)
        } else {
            // 隐私模式：磁盘旧缓存含明文网址痕迹，直接删除（含明文 URL 的
            // IndexedDB 目录名/Preferences/Network Persistent State 等）
            if std::path::Path::new(&disk_cache).exists() {
                let _ = std::fs::remove_dir_all(&disk_cache);
                eprintln!("[cache] 已删除磁盘旧缓存（隐私模式）");
            }
            (shm, true)
        }
    } else {
        (disk_cache.clone(), false)
    };
    // 旧版目录迁移（磁盘模式）
    let old_cache = format!("{home}/.cache/lite-browser-cef");
    if !std::path::Path::new(&cache).exists() && std::path::Path::new(&old_cache).exists() {
        let _ = std::fs::rename(&old_cache, &cache);
    }
    // 上一版的缓存目录同理。隐私模式不迁：那等于把含明文网址的磁盘缓存搬进内存盘
    let prev_cache = format!("{home}/.cache/LiteBrowser-cef");
    if !using_memory
        && !std::path::Path::new(&cache).exists()
        && std::path::Path::new(&prev_cache).exists()
    {
        let _ = std::fs::rename(&prev_cache, &cache);
    }
    let _ = std::fs::create_dir_all(&cache);
    let settings = Settings {
        no_sandbox: 1, // 无 root，无法安装 setuid 的 chrome-sandbox
        external_message_pump: 1, // cef-rs osr 官方姿势：外部泵 + 全速轮询
        windowless_rendering_enabled: 1, // OSR 离屏渲染
        cache_path: CefString::from(cache.as_str()),
        root_cache_path: CefString::from(cache.as_str()),
        log_severity: LogSeverity::WARNING,
        ..Default::default()
    };

    let mut app = crate::bridge::LiteApp::new(initial_url);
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

    // 低频兜底泵（正常调度走 crate::bridge::on_schedule_message_pump_work，
    // 该回调把 CEF 的泵请求按需派发回主线程，空闲时 CPU 可回落）
    // 心跳（诊断用，LITE_HEARTBEAT=1 才打印）：主循环卡死（X 死锁）时日志停止滚动
    let beats = std::rc::Rc::new(std::cell::Cell::new(0u32));
    let hb_log = std::env::var("LITE_HEARTBEAT").is_ok();
    glib::timeout_add_local(std::time::Duration::from_millis(16), {
        let beats = beats.clone();
        move || {
            do_message_loop_work();
            let n = beats.get() + 1;
            beats.set(n);
            if hb_log && n % 60 == 0 {
                println!("[beat] {n}");
            }
            glib::ControlFlow::Continue
        }
    });

    // 内存缓存驱逐监控：每 30s 统计缓存性目录（不碰 Cookies/IndexedDB），
    // 超配额按站点 LRU 驱逐（atime 近似；只删可再生缓存，活跃文件保护）
    if using_memory {
        let cache_root = cache.clone();
        let quota = prefs0.cache_quota_mb as u64 * 1048576;
        glib::timeout_add_local(std::time::Duration::from_secs(30), move || {
            cache_evict(&cache_root, quota);
            glib::ControlFlow::Continue
        });
    }

    gtk::main();

    shutdown();

    // CEF headless 已知退出竞态：shutdown 后 libc exit 的 atexit/ld.so
    // fini 链中某回调为野指针（core 实测：exit→ld-linux→0x2d48 段错误，
    // 伴随 SharedImage mailbox 清理错误）。_exit 直接终止跳过析构链。
    // 数据安全：收藏/设置均即时 fs::write 落盘，缓存已随 shutdown 刷出。
    extern "C" {
        fn _exit(code: i32) -> !;
    }
    unsafe {
        _exit(0);
    }
}

/// /dev/shm 可用字节（statfs；失败返回 0 → 调用方降级磁盘）
fn shm_avail_bytes() -> u64 {
    use std::mem::zeroed;
    #[repr(C)]
    struct StatFs {
        f_type: i64, f_bsize: i64, f_blocks: u64, f_bfree: u64, f_bavail: u64,
        f_files: u64, f_ffree: u64, f_fsid: [i32; 2], f_namelen: i64,
        f_frsize: i64, f_flags: i64, f_spare: [i64; 4],
    }
    extern "C" {
        fn statfs(path: *const std::os::raw::c_char, buf: *mut StatFs) -> i32;
    }
    unsafe {
        let mut st: StatFs = zeroed();
        let path = b"/dev/shm\0";
        if statfs(path.as_ptr() as *const _, &mut st) == 0 {
            let bs = if st.f_frsize > 0 { st.f_frsize as u64 } else { st.f_bsize as u64 };
            st.f_bavail * bs
        } else {
            0
        }
    }
}


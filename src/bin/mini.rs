//! 最小 GTK+CEF 复现：排除壳的所有功能，验证基础嵌入。
//! 运行：dist 目录下 ./mini --ozone-platform=x11 --disable-gpu --no-sandbox --no-zygote <url>

use cef::*;
use gtk::prelude::*;
use std::cell::RefCell;

thread_local! {
    static FIXED: RefCell<Option<gtk::Fixed>> = const { RefCell::new(None) };
}

wrap_app! {
    struct MiniApp;

    impl App {
        fn browser_process_handler(&self) -> Option<BrowserProcessHandler> {
            Some(MiniHandler::new())
        }
    }
}

wrap_browser_process_handler! {
    struct MiniHandler;

    impl BrowserProcessHandler {
        fn on_context_initialized(&self) {
            FIXED.with(|f| {
                let Some(fixed) = f.borrow().clone() else { return };
                let Some(gdk_win) = fixed.window() else {
                    eprintln!("[mini] fixed 无 gdk window（未 realize）");
                    return;
                };
                let Ok(x11_win) = gdk_win.downcast::<gdkx11::X11Window>() else {
                    eprintln!("[mini] 非 X11 window");
                    return;
                };
                let xid = x11_win.xid() as u64;
                println!("[mini] parent xid = {xid:#x}");
                let alloc = fixed.allocation();
                // 终极二分：parent=0（CEF 自建顶层窗口，cefsimple 同款路径）
                let wi = WindowInfo {
                    runtime_style: RuntimeStyle::ALLOY,
                    ..Default::default()
                };
                let mut client = MiniClient::new();
                let url = CefString::from("https://www.baidu.com/");
                let r = browser_host_create_browser(
                    Some(&wi), Some(&mut client), Some(&url),
                    Some(&BrowserSettings::default()), None, None,
                );
                println!("[mini] create_browser -> {r}");
            });
        }
    }
}

wrap_client! {
    struct MiniClient;

    impl Client {}
}

fn main() {
    let _ = api_hash(sys::CEF_API_VERSION_LAST, 0);
    let args = args::Args::new();
    let Some(cmd) = args.as_cmd_line() else { std::process::exit(1) };
    let is_browser = cmd.has_switch(Some(&CefString::from("type"))) != 1;
    let code = execute_process(Some(args.as_main_args()), None, std::ptr::null_mut());
    if !is_browser {
        if code >= 0 { return; }
        std::process::exit(1);
    }
    std::env::set_var("GDK_BACKEND", "x11");
    gtk::init().unwrap();

    let window = gtk::Window::new(gtk::WindowType::Toplevel);
    window.set_default_size(1000, 700);
    window.set_title("mini");
    if let Some(screen) = gtk::prelude::WidgetExt::screen(&window) {
        if let Some(vis) = screen.system_visual() {
            window.set_visual(Some(&vis));
        }
    }
    let fixed = gtk::Fixed::new();
    window.add(&fixed);
    fixed.connect_map(|host| {
        // 占位：真正创建在 on_context_initialized（此时已 map）
        let _ = host;
    });
    FIXED.with(|f| *f.borrow_mut() = Some(fixed));
    window.show_all();

    let settings = Settings {
        no_sandbox: 1,
        ..Default::default()
    };
    let mut app = MiniApp::new();
    if initialize(Some(args.as_main_args()), Some(&settings), Some(&mut app), std::ptr::null_mut()) != 1 {
        eprintln!("[mini] CEF init failed");
        std::process::exit(1);
    }
    println!("[mini] initialized, entering CEF message loop");

    // CEF 主导消息循环（GTK 集成下 CEF 循环内部泵 GTK 事件，与 cefclient/cefsimple 一致）
    window.show_all();
    run_message_loop();
    shutdown();
}

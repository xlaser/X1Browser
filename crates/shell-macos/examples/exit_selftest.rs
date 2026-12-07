//! 退出自检——会短暂弹出设置窗口，自检结束自动退出：
//!
//!   cargo run -p shell-macos --example exit_selftest
//!
//! 起因：2026-12-02 发现"打开过设置窗口、再关掉最后一个标签"退出时段错误
//! （SIGSEGV at 0x20，栈顶 objc_release，调用链 exit → 线程局部变量析构 → 释放 SETTINGS 里的
//! NSWindow）。对一个 isa 已清零（已销毁）的对象发 release 正是这个现场。设置窗口带红色
//! 关闭按钮，而 NSWindow 默认"关闭即 release"（releasedWhenClosed）：点红钮时窗口被销毁，
//! SETTINGS 里从此留着一个悬垂引用——退出时去释放它就崩，再点齿轮打开设置也是在用它。
//! 只读代码看不出来，所以有了这个自检。
//!
//! 做法：父进程起一个子进程。子进程建 Shell、打开设置窗口、像点红钮一样关掉它（performClose）、
//! 跑一会儿 run loop（等于 AppKit 把这个事件处理完）、再重新打开，最后关掉最后一个标签，
//! 走真实退出路径（close_tab → NSApp terminate → exit）。父进程看子进程的退出状态和它打印的结果。
//! 通过标准：红钮关闭后窗口对象还在、重新打开的还是同一个窗口，且子进程正常退出（退出码 0）。
//! 崩溃（被信号终止）、没退出、任何一项检查不成立都算失败。
//!
//! 不装真实的 AppDelegate：它会在 run loop 上 activate 应用、抢走焦点。退出路径只经过
//! NSApp terminate，没有 delegate 时默认就是 TerminateNow。

// 自检用 #[path] 把整个源码模块包进来，只调用其中一小部分：没被调用的函数在这里是正常的
#![allow(dead_code)]

#[path = "../src/adblock.rs"]
mod adblock;
#[path = "../src/drawer.rs"]
mod drawer;
#[path = "../src/bookmarks_panel.rs"]
mod bookmarks_panel;
#[path = "../src/bookmark_bar.rs"]
mod bookmark_bar;
#[path = "../src/delegates.rs"]
mod delegates;
#[path = "../src/download_panel.rs"]
mod download_panel;
#[path = "../src/downloads.rs"]
mod downloads;
#[path = "../src/cookies.rs"]
mod cookies;
#[path = "../src/history_panel.rs"]
mod history_panel;
#[path = "../src/hover.rs"]
mod hover;
#[path = "../src/settings.rs"]
mod settings;
#[path = "../src/site_list_editor.rs"]
mod site_list_editor;
#[path = "../src/favicon.rs"]
mod favicon;
#[path = "../src/shell.rs"]
mod shell;
#[path = "../src/stats.rs"]
mod stats;
#[path = "../src/tabbar.rs"]
mod tabbar;

use objc2::{class, msg_send, MainThreadMarker};
use objc2_app_kit::{NSApplicationActivationPolicy, NSWindowStyleMask};
use objc2_foundation::NSString;
use std::os::unix::process::ExitStatusExt;
use std::process::Command;

const CHILD_ENV: &str = "LITE_EXIT_SELFTEST_CHILD";

/// 跑主线程 run loop 一小段时间
fn pump(seconds: f64) {
    unsafe {
        let run_loop: objc2::rc::Retained<objc2::runtime::AnyObject> = msg_send![class!(NSRunLoop), currentRunLoop];
        // NSDefaultRunLoopMode 的实际取值
        let mode = NSString::from_str("kCFRunLoopDefaultMode");
        let until: objc2::rc::Retained<objc2::runtime::AnyObject> =
            msg_send![class!(NSDate), dateWithTimeIntervalSinceNow: seconds];
        let _: objc2::runtime::Bool = msg_send![&*run_loop, runMode: &*mode, beforeDate: &*until];
    }
}

/// 标题是"设置"的那个窗口：（地址，是否上屏）。只留地址、不留引用：自检自己不能把窗口留住
fn settings_window(mtm: MainThreadMarker) -> Option<(usize, bool)> {
    objc2_app_kit::NSApp(mtm)
        .windows()
        .into_iter()
        .find(|w| w.title().to_string() == "设置")
        .map(|w| (objc2::rc::Retained::as_ptr(&w) as usize, w.isVisible()))
}

fn child() -> i32 {
    objc2::rc::autoreleasepool(|_| {
        let mtm = MainThreadMarker::new().unwrap();
        objc2_app_kit::NSApp(mtm).setActivationPolicy(NSApplicationActivationPolicy::Accessory);

        let sh = shell::Shell::create("about:blank");
        // 主窗口不上屏；设置窗口要上屏，红钮那条路才和用户操作一致
        sh.window.orderOut(None);
        let mut failed: Vec<String> = Vec::new();

        // 1–2. 打开设置窗口，像点红钮一样关掉它。放在一层 autoreleasepool 里：
        //      哪怕 AppKit 把 release 丢进池子，出池时也会兑现，下面的存活检查才作数
        let (opened, closable) = objc2::rc::autoreleasepool(|_| {
            shell::with_shell(|sh| sh.toggle_drawer(drawer::Drawer::Settings));
            let w = objc2_app_kit::NSApp(mtm)
                .windows()
                .into_iter()
                .find(|w| w.title().to_string() == "设置");
            let Some(w) = w else { return (None, false) };
            let closable = w.styleMask().contains(NSWindowStyleMask::Closable);
            let addr = objc2::rc::Retained::as_ptr(&w) as usize;
            w.performClose(None);
            pump(0.2);
            (Some(addr), closable)
        });
        let Some(first) = opened else {
            println!("RESULT: FAIL");
            println!("   - 设置窗口没打开：自检本身有问题");
            let _ = std::io::Write::flush(&mut std::io::stdout());
            return 1;
        };
        println!("✓ 设置窗口打开了");
        if closable {
            println!("✓ 设置窗口带红色关闭按钮");
        } else {
            failed.push("设置窗口没有关闭按钮：这个自检就测不到红钮路径了".into());
        }

        // 3. 红钮只是把窗口藏起来：窗口对象必须还在，否则 SETTINGS 里留的就是悬垂引用
        let alive = settings_window(mtm).map(|(a, _)| a) == Some(first);
        if alive {
            println!("✓ 红钮关闭后，设置窗口对象还在");
        } else {
            failed.push("红钮关闭后设置窗口对象没了：被 AppKit 释放了，SETTINGS 里留的是悬垂引用".into());
        }

        // 4. 再点一次齿轮：重新打开的应当还是同一个窗口（show 的语义：已存在则置前）
        //    窗口已经没了就跳过——对着悬垂引用调 show 只是把崩溃提前，这一步本身查不出东西
        if alive {
            shell::with_shell(|sh| sh.toggle_drawer(drawer::Drawer::Settings));
            match settings_window(mtm) {
                Some((a, true)) if a == first => println!("✓ 重新打开的还是同一个窗口，而且上屏了"),
                Some((a, false)) if a == first => failed.push("重新打开后窗口没有上屏".into()),
                Some(_) => failed.push("重新打开的是另一个窗口：原来那个被销毁了".into()),
                None => failed.push("重新打开后找不到设置窗口".into()),
            }
            shell::with_shell(|sh| sh.hide_drawer(drawer::Drawer::Settings));
        }

        let _ = std::io::Write::flush(&mut std::io::stdout());
        if failed.is_empty() {
            println!("RESULT: PASS");
        } else {
            println!("RESULT: FAIL");
            for f in &failed {
                println!("   - {f}");
            }
        }
        let _ = std::io::Write::flush(&mut std::io::stdout());

        // 5. 关掉最后一个标签：真实退出路径。走到这里进程应当直接 exit(0)，不会再回来
        sh.close_tab(0);
        eprintln!("✗ 关掉最后一个标签后进程没有退出");
        3
    })
}

fn parent() -> i32 {
    let exe = std::env::current_exe().expect("找不到自己的可执行文件");
    let out = Command::new(&exe).env(CHILD_ENV, "1").output().expect("起不了子进程");
    // 子进程的输出原样转出来：它可能崩，看不到它打印了什么就说不清是哪一步
    print!("{}", String::from_utf8_lossy(&out.stdout));
    eprint!("{}", String::from_utf8_lossy(&out.stderr));
    let passed = String::from_utf8_lossy(&out.stdout).contains("RESULT: PASS");
    let status = out.status;
    if status.success() && passed {
        println!("✅ 退出自检通过");
        return 0;
    }
    let why = match (status.code(), status.signal()) {
        (_, Some(sig)) => format!("子进程被信号 {sig} 终止（11 = SIGSEGV：退出时崩了）"),
        (Some(code), None) => format!("子进程退出码 {code}"),
        _ => "子进程状态未知".into(),
    };
    println!("❌ 退出自检未通过：{why}");
    1
}

fn main() {
    if std::env::var_os(CHILD_ENV).is_some() {
        std::process::exit(child());
    }
    std::process::exit(parent());
}

//! 退出自检——不上屏的设置抽屉生命周期与真实退出路径：
//!
//!   cargo run -p shell-macos --example exit_selftest
//!
//! 起因：2026-12-02 发现"打开过设置、再关掉最后一个标签"退出时段错误
//! （SIGSEGV at 0x20，栈顶 objc_release，调用链 exit → 线程局部变量析构 → 释放 SETTINGS 里的
//! 视图对象）。对一个 isa 已清零（已销毁）的对象发 release 正是这个现场。设置现在不是独立
//! NSWindow，而是 Shell 持有的 settings_drawer；关闭抽屉同样不能销毁 SETTINGS 里的 root，
//! 否则退出时释放悬垂引用仍会崩，再点齿轮打开设置也是在用它。
//!
//! 做法：父进程起一个子进程。子进程建 Shell 并 orderOut 主窗口，打开设置抽屉、关闭并跑一会儿
//! run loop，再重新打开。测试只记录 settings_drawer 与 root 的地址；root 的 Retained 只在短作用域
//! 存在，自检自身不会延长对象寿命。最后关掉最后一个标签，走真实退出路径
//! （close_tab → NSApp terminate → exit）。父进程看子进程的退出状态和它打印的结果。
//! 通过标准：初始抽屉隐藏，关闭后抽屉仍隐藏且两个对象地址不变，重新打开的还是同一组对象，
//! 子进程正常退出（退出码 0）。崩溃（被信号终止）、没退出、任何一项检查不成立都算失败。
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
#[path = "../src/scripts_panel.rs"] mod scripts_panel;
#[path = "../src/localstore.rs"] mod localstore;
#[path = "../src/automation_bridge.rs"] mod automation_bridge;
#[path = "../src/shell.rs"]
mod shell;
#[path = "../src/stats.rs"]
mod stats;
#[path = "../src/tabbar.rs"]
mod tabbar;

use objc2::rc::Retained;
use objc2::{class, msg_send, MainThreadMarker};
use objc2_app_kit::NSApplicationActivationPolicy;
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

/// 设置抽屉与 root 的地址。root 的 Retained 只活在内层作用域，自检不会替生产代码续命。
fn settings_addresses(mtm: MainThreadMarker, sh: &shell::Shell) -> (usize, usize) {
    let drawer = Retained::as_ptr(&sh.settings_drawer) as usize;
    let root = {
        let root = settings::build_content(mtm);
        Retained::as_ptr(&root) as usize
    };
    (drawer, root)
}

fn child() -> i32 {
    objc2::rc::autoreleasepool(|_| {
        let mtm = MainThreadMarker::new().unwrap();
        objc2_app_kit::NSApp(mtm).setActivationPolicy(NSApplicationActivationPolicy::Accessory);

        let sh = shell::Shell::create("about:blank");
        // 整个自检不上屏；抽屉的 isHidden 只表示它在主窗口内容树里的可见状态。
        sh.window.orderOut(None);
        let mut failed: Vec<String> = Vec::new();

        // 1. 初始状态：主窗口 orderOut，设置抽屉尚未打开。
        if !sh.window.isVisible() && sh.settings_drawer.isHidden() {
            println!("✓ 主窗口未上屏，设置抽屉初始隐藏");
        } else {
            if sh.window.isVisible() {
                failed.push("主窗口上屏了：自检不能抢焦点".into());
            }
            if !sh.settings_drawer.isHidden() {
                failed.push("设置抽屉初始应当隐藏".into());
            }
        }

        // 2. 打开抽屉，只记录两个地址；settings_addresses 内的 root Retained 已释放。
        let first = settings_addresses(mtm, &sh);
        shell::with_shell(|sh| sh.toggle_drawer(drawer::Drawer::Settings));
        if sh.settings_drawer.isHidden() {
            println!("RESULT: FAIL");
            println!("   - 设置抽屉没打开：自检本身有问题");
            let _ = std::io::Write::flush(&mut std::io::stdout());
            return 1;
        }
        println!("✓ 设置抽屉已打开");

        // 3. 关闭只是隐藏：run loop 完成后抽屉仍隐藏，两个对象都不能被销毁。
        settings::close();
        pump(0.2);
        if sh.settings_drawer.isHidden() {
            println!("✓ 关闭后设置抽屉仍隐藏");
        } else {
            failed.push("关闭后设置抽屉没有隐藏".into());
        }
        let alive = settings_addresses(mtm, &sh) == first;
        if alive {
            println!("✓ 关闭后设置抽屉与 root 地址不变，对象仍在");
        } else {
            failed.push("关闭后设置抽屉或 root 地址变了：原对象可能已被销毁".into());
        }

        // 4. 再点一次齿轮：重新可见的应当还是同一组对象。对象已经没了就跳过，
        //    避免把悬垂引用继续用于重开；最后的真实退出路径仍会捕获释放崩溃。
        if alive {
            shell::with_shell(|sh| sh.toggle_drawer(drawer::Drawer::Settings));
            let visible = !sh.settings_drawer.isHidden();
            let same = settings_addresses(mtm, &sh) == first;
            match (visible, same) {
                (true, true) => println!("✓ 重新打开的还是同一个设置抽屉与 root"),
                (false, _) => failed.push("重新打开后设置抽屉不可见".into()),
                (_, false) => failed.push("重新打开的是另一个设置抽屉或 root".into()),
            }
            settings::close();
            if sh.settings_drawer.isHidden() {
                println!("✓ 设置抽屉已再次关闭");
            } else {
                failed.push("再次关闭设置抽屉失败".into());
            }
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

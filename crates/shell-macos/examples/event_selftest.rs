//! 事件入口自检——不开窗口、不上屏、不注入任何输入：
//!
//!   cargo run -p shell-macos --example event_selftest
//!
//! 在主线程建一个不上屏的 LiteWindow，手工构造鼠标 / 键盘事件喂给它的 sendEvent:。
//! 通过标准：每一类事件经过入口都不出错，且窗口始终没有上屏。
//! （系统不给未上屏的窗口往视图里派发事件，所以"事件是否到了视图"在这里测不了；
//! 入口是否出错才是关键——出错时程序会直接中止，输出停在出事的那个事件上。）
//!
//! 起因：2026-12-02 在 sendEvent: 里对每个事件都读了 keyCode / charactersIgnoringModifiers，
//! 而这两个属性只对键盘事件合法，鼠标事件上调用会抛 ObjC 异常，事件被静默吞掉——
//! 整个窗口点不动、也没有 hover。只读代码看不出来，所以有了这个自检。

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
use objc2::{define_class, msg_send, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSApplicationActivationPolicy, NSBackingStoreType, NSEvent, NSEventModifierFlags, NSEventType,
    NSView, NSWindowStyleMask,
};
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};
use shell::LiteWindow;
use std::cell::Cell;

#[derive(Default)]
struct Counters {
    left_down: Cell<u32>,
    right_down: Cell<u32>,
    key_down: Cell<u32>,
}

// 内容视图：只负责数自己收到了哪些事件
define_class! {
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Counters]
    struct ProbeView;

    impl ProbeView {
        #[unsafe(method(mouseDown:))]
        unsafe fn mouse_down(&self, _event: &NSEvent) {
            self.ivars().left_down.set(self.ivars().left_down.get() + 1);
        }

        #[unsafe(method(rightMouseDown:))]
        unsafe fn right_mouse_down(&self, _event: &NSEvent) {
            self.ivars().right_down.set(self.ivars().right_down.get() + 1);
        }

        #[unsafe(method(keyDown:))]
        unsafe fn key_down(&self, _event: &NSEvent) {
            self.ivars().key_down.set(self.ivars().key_down.get() + 1);
        }
    }
}

fn main() {
    objc2::rc::autoreleasepool(|_| unsafe {
        let mtm = MainThreadMarker::new().unwrap();
        let app = objc2_app_kit::NSApp(mtm);
        // 不在 dock / 切换器里出现
        app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);

        let window: Retained<LiteWindow> = msg_send![
            super(LiteWindow::alloc(mtm).set_ivars(())),
            initWithContentRect: NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(400.0, 300.0)),
            styleMask: NSWindowStyleMask::Titled | NSWindowStyleMask::Resizable,
            backing: NSBackingStoreType::Buffered,
            defer: false,
        ];
        let probe: Retained<ProbeView> =
            msg_send![super(ProbeView::alloc(mtm).set_ivars(Counters::default())), init];
        window.setContentView(Some(&probe));
        // 注意：始终不调用 orderFront / makeKeyAndOrderFront，窗口不上屏
        let visible = window.isVisible();
        println!(
            "窗口内容区 {:?}；{}",
            probe.frame(),
            if visible { "⚠ 窗口上屏了（不应该）" } else { "窗口未上屏（符合预期）" }
        );
        let _ = std::io::Write::flush(&mut std::io::stdout());

        let win = window.windowNumber();
        let at = NSPoint::new(200.0, 150.0);
        let mouse = |kind: NSEventType, clicks: isize| {
            NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
                kind, at, NSEventModifierFlags::empty(), 0.0, win, None, 1, clicks, 0.0,
            )
        };
        let key = |flags: NSEventModifierFlags, ch: &str, code: u16| {
            NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
                NSEventType::KeyDown, at, flags, 0.0, win, None,
                &NSString::from_str(ch), &NSString::from_str(ch), false, code,
            )
        };
        let cmd = NSEventModifierFlags::Command;

        println!("构造测试事件…");
        let _ = std::io::Write::flush(&mut std::io::stdout());
        // 注意：每个类型要用对构造函数（比如滚轮有专用接口），用错会直接抛异常
        let cases: [(&str, Option<Retained<NSEvent>>); 8] = [
            ("左键按下", mouse(NSEventType::LeftMouseDown, 1)),
            ("左键松开", mouse(NSEventType::LeftMouseUp, 1)),
            ("左键拖动", mouse(NSEventType::LeftMouseDragged, 1)),
            ("右键按下", mouse(NSEventType::RightMouseDown, 1)),
            ("鼠标移动", mouse(NSEventType::MouseMoved, 0)),
            ("Cmd+W 按下", key(cmd, "w", 0x0D)),
            ("Cmd+T 按下", key(cmd, "t", 0x11)),
            ("普通字母键 a", key(NSEventModifierFlags::empty(), "a", 0x00)),
        ];
        // 喂给窗口的入口。Objective-C 异常在 Rust 这边接不住（接了反而直接 abort），
        // 所以不包 catch：入口一旦抛异常程序就中止，输出停在出错的那一个事件上
        println!("往不上屏的 LiteWindow 喂 {} 个事件：", cases.len());
        let mut failed = 0usize;
        for (label, event) in cases.iter() {
            let Some(event) = event else {
                println!("  ✗ {label}: 构造不出来");
                failed += 1;
                continue;
            };
            // 先把名字打出来再喂：中止时就知道是哪个事件出的事
            print!("  {label} … ");
            let _ = std::io::Write::flush(&mut std::io::stdout());
            let _: () = msg_send![&*window, sendEvent: &**event];
            println!("✓");
        }

        let counters = probe.ivars();
        let (left, right, keys) = (
            counters.left_down.get(),
            counters.right_down.get(),
            counters.key_down.get(),
        );
        // 仅作参考：系统不给未上屏的窗口往视图派发事件，所以这里通常是 0，不代表有问题
        println!("（参考）内容视图收到：左键 {left} 次、右键 {right} 次、按键 {keys} 次");

        // 通过标准：每一类事件经过入口都不出错，且窗口始终没有上屏。
        // 入口一旦出错程序会直接中止，走不到这里
        let ok = failed == 0 && !visible;
        if ok {
            println!("✅ 事件入口正常：{} 类事件都通过了窗口入口", cases.len());
        } else {
            println!("❌ 事件入口有问题（出错 {failed} 个；窗口上屏 = {visible}）");
            std::process::exit(1);
        }
    });
}

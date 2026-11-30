//! CEF App：on_context_initialized 创建主壳（窗口 + 首个标签）。

use cef::*;

wrap_app! {
    pub struct LiteApp {
        initial_url: String,
    }

    impl App {
        fn browser_process_handler(&self) -> Option<BrowserProcessHandler> {
            Some(X1BrowserProcessHandler::new(self.initial_url.clone()))
        }
    }
}

wrap_browser_process_handler! {
    struct X1BrowserProcessHandler {
        initial_url: String,
    }

    impl BrowserProcessHandler {
        fn on_context_initialized(&self) {
            // UI 线程：创建主壳
            crate::shell::Shell::create(&self.initial_url);
        }
    }
}
//! CEF 158.1 (`tauri-apps/cef-rs`) runtime implementation behind `--features cef`.
//!
//! All CEF FFI interactions are strictly isolated inside this module.

use crate::{REALISTIC_CHROMIUM_UA, ensure_no_forbidden_flags};
use cef::*;
use core_types::{GEMINI_APP_URL, GeminiError, IpcCommand, LaunchPlan, Result};
use std::cell::RefCell;
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::mpsc::Receiver;

thread_local! {
    static UI_WINDOW: RefCell<Option<Window>> = const { RefCell::new(None) };
}

wrap_life_span_handler! {
    struct GeminiLifeSpanHandler {
        quit_requested: Arc<AtomicBool>,
    }

    impl LifeSpanHandler {
        fn do_close(&self, _browser: Option<&mut Browser>) -> ::std::os::raw::c_int {
            0
        }

        fn on_before_close(&self, _browser: Option<&mut Browser>) {
            if self.quit_requested.load(Ordering::SeqCst) {
                quit_message_loop();
            }
        }
    }
}

wrap_client! {
    struct GeminiClient {
        quit_requested: Arc<AtomicBool>,
    }

    impl Client {
        fn life_span_handler(&self) -> Option<LifeSpanHandler> {
            Some(GeminiLifeSpanHandler::new(Arc::clone(&self.quit_requested)))
        }
    }
}

wrap_browser_view_delegate! {
    struct GeminiBrowserViewDelegate;

    impl ViewDelegate {}

    impl BrowserViewDelegate {}
}

wrap_window_delegate! {
    struct GeminiWindowDelegate {
        browser_view: BrowserView,
        quit_requested: Arc<AtomicBool>,
    }

    impl ViewDelegate {}

    impl PanelDelegate {}

    impl WindowDelegate {
        fn on_window_created(&self, window: Option<&mut Window>) {
            if let Some(window) = window {
                let mut view = View::from(&self.browser_view);
                window.add_child_view(Some(&mut view));
                window.set_title(Some(&CefString::from("Google Gemini")));
                window.show();
                UI_WINDOW.with(|slot| {
                    *slot.borrow_mut() = Some(window.clone());
                });
            }
        }

        fn initial_bounds(&self, _window: Option<&mut Window>) -> Rect {
            Rect {
                x: 0,
                y: 0,
                width: 1200,
                height: 840,
            }
        }

        fn can_close(&self, window: Option<&mut Window>) -> ::std::os::raw::c_int {
            if self.quit_requested.load(Ordering::SeqCst) {
                1
            } else {
                if let Some(window) = window {
                    window.hide();
                }
                0
            }
        }

        fn on_window_destroyed(&self, _window: Option<&mut Window>) {
            UI_WINDOW.with(|slot| {
                *slot.borrow_mut() = None;
            });
            quit_message_loop();
        }
    }
}

wrap_browser_process_handler! {
    struct GeminiBrowserProcessHandler {
        quit_requested: Arc<AtomicBool>,
    }

    impl BrowserProcessHandler {
        fn on_context_initialized(&self) {
            let mut client = GeminiClient::new(Arc::clone(&self.quit_requested));
            let mut view_delegate = GeminiBrowserViewDelegate::new();
            let browser_settings = BrowserSettings::default();
            let url = CefString::from(GEMINI_APP_URL);

            let Some(browser_view) = browser_view_create(
                Some(&mut client),
                Some(&url),
                Some(&browser_settings),
                None,
                None,
                Some(&mut view_delegate),
            ) else {
                quit_message_loop();
                return;
            };

            let mut window_delegate =
                GeminiWindowDelegate::new(browser_view, Arc::clone(&self.quit_requested));
            if window_create_top_level(Some(&mut window_delegate)).is_none() {
                quit_message_loop();
            }
        }
    }
}

wrap_app! {
    struct GeminiCefApp {
        switches: Vec<String>,
        quit_requested: Arc<AtomicBool>,
    }

    impl App {
        fn on_before_command_line_processing(
            &self,
            _process_type: Option<&CefString>,
            command_line: Option<&mut CommandLine>,
        ) {
            let Some(cmd) = command_line else {
                return;
            };
            for raw in &self.switches {
                let switch = raw.trim_start_matches("--");
                if switch.is_empty() {
                    continue;
                }
                if let Some((name, value)) = switch.split_once('=') {
                    cmd.append_switch_with_value(
                        Some(&CefString::from(name)),
                        Some(&CefString::from(value)),
                    );
                } else {
                    cmd.append_switch(Some(&CefString::from(switch)));
                }
            }
        }

        fn browser_process_handler(&self) -> Option<BrowserProcessHandler> {
            Some(GeminiBrowserProcessHandler::new(Arc::clone(
                &self.quit_requested,
            )))
        }
    }
}

wrap_task! {
    struct IpcUiTask {
        cmd: IpcCommand,
        quit_requested: Arc<AtomicBool>,
    }

    impl Task {
        fn execute(&self) {
            match self.cmd {
                IpcCommand::Show => {
                    UI_WINDOW.with(|slot| {
                        if let Some(window) = slot.borrow().as_ref() {
                            window.show();
                            window.activate();
                        }
                    });
                }
                IpcCommand::Hide => {
                    UI_WINDOW.with(|slot| {
                        if let Some(window) = slot.borrow().as_ref() {
                            window.hide();
                        }
                    });
                }
                IpcCommand::Quit => {
                    self.quit_requested.store(true, Ordering::SeqCst);
                    let closed = UI_WINDOW.with(|slot| {
                        if let Some(window) = slot.borrow().as_ref() {
                            window.close();
                            true
                        } else {
                            false
                        }
                    });
                    if !closed {
                        quit_message_loop();
                    }
                }
                IpcCommand::Status => {}
            }
        }
    }
}

pub fn run(plan: &LaunchPlan, mut rx: Receiver<IpcCommand>) -> Result<()> {
    ensure_no_forbidden_flags(&plan.args)?;

    let profile_dir = plan
        .profile_dir
        .as_deref()
        .ok_or_else(|| GeminiError::InvalidConfig("CEF plan missing profile_dir".to_string()))?;
    fs::create_dir_all(profile_dir)?;

    let args = Args::new();
    let quit_requested = Arc::new(AtomicBool::new(false));
    let mut app = GeminiCefApp::new(plan.args.clone(), Arc::clone(&quit_requested));

    let exit_code = execute_process(Some(args.as_main_args()), Some(&mut app), std::ptr::null_mut());
    if exit_code >= 0 {
        std::process::exit(exit_code);
    }

    let settings = build_cef_settings(&plan.executable, profile_dir);
    let init_ok = initialize(
        Some(args.as_main_args()),
        Some(&settings),
        Some(&mut app),
        std::ptr::null_mut(),
    );
    if init_ok == 0 {
        return Err(GeminiError::BackendUnavailable(
            "cef::initialize returned 0 (failed to initialize CEF runtime)".to_string(),
        ));
    }

    let ipc_quit = Arc::clone(&quit_requested);
    let ipc_thread = std::thread::spawn(move || {
        while let Some(cmd) = rx.blocking_recv() {
            let should_stop = cmd == IpcCommand::Quit;
            let mut task = IpcUiTask::new(cmd, Arc::clone(&ipc_quit));
            post_task(ThreadId::UI, Some(&mut task));
            if should_stop {
                break;
            }
        }
    });

    run_message_loop();
    quit_requested.store(true, Ordering::SeqCst);
    shutdown();
    drop(ipc_thread);
    Ok(())
}

fn build_cef_settings(cef_dir: &Path, profile_dir: &Path) -> Settings {
    let profile_str = profile_dir.to_string_lossy();
    let cef_dir_str = cef_dir.to_string_lossy();
    let locales_dir = cef_dir.join("locales");
    let locales_str = locales_dir.to_string_lossy();

    Settings {
        no_sandbox: 0,
        remote_debugging_port: 0,
        persist_session_cookies: 1,
        cache_path: CefString::from(profile_str.as_ref()),
        root_cache_path: CefString::from(profile_str.as_ref()),
        user_agent: CefString::from(REALISTIC_CHROMIUM_UA),
        resources_dir_path: CefString::from(cef_dir_str.as_ref()),
        locales_dir_path: CefString::from(locales_str.as_ref()),
        ..Default::default()
    }
}

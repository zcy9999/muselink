//! 托盘使用统一的应用图标；连接状态显示在提示和菜单中。
use crate::{
    Services,
    profile::Language,
    tunnel::{Health, TunnelStatus},
    updater::UpdaterRuntime,
};
use std::sync::Mutex;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager};
struct TrayItems {
    toggle: MenuItem<tauri::Wry>,
    status: MenuItem<tauri::Wry>,
    update: MenuItem<tauri::Wry>,
    show: MenuItem<tauri::Wry>,
    quit: MenuItem<tauri::Wry>,
    has_update_item: Mutex<bool>,
}
pub fn build_tray(app: &AppHandle) -> tauri::Result<()> {
    let status = MenuItem::with_id(app, "status", "", false, None::<&str>)?;
    let update = MenuItem::with_id(app, "update", "", true, None::<&str>)?;
    let toggle = MenuItem::with_id(app, "toggle", "", true, None::<&str>)?;
    let show = MenuItem::with_id(app, "show", "", true, None::<&str>)?;
    let sep = PredefinedMenuItem::separator(app)?;
    let quit = MenuItem::with_id(app, "quit", "", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&status, &toggle, &show, &sep, &quit])?;
    app.manage(TrayItems {
        toggle,
        status,
        update,
        show,
        quit,
        has_update_item: Mutex::new(false),
    });
    TrayIconBuilder::with_id("main")
        .icon(tauri::include_image!("icons/32x32.png"))
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "show" => show_main(app),
            "update" => crate::updater::open_update_prompt(app),
            "quit" => app.exit(0),
            "toggle" => {
                let state = app.state::<Services>().inner().clone();
                tauri::async_runtime::spawn(async move {
                    let enable = !state.desktop_state().desired_enabled;
                    if let Err(e) = state.toggle(enable).await {
                        state.logs.runtime_entry("error", &e);
                    }
                });
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main(tray.app_handle());
            }
        })
        .build(app)?;
    refresh_inner(app);
    Ok(())
}
pub fn spawn_status_watcher(app: AppHandle, mut rx: tokio::sync::watch::Receiver<TunnelStatus>) {
    tauri::async_runtime::spawn(async move {
        while rx.changed().await.is_ok() {
            refresh(&app);
        }
    });
}
pub fn refresh(app: &AppHandle) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        refresh_inner(&handle);
    });
}
fn update_menu_label(language: Language, version: &str) -> String {
    crate::profile::msgf_for(
        language,
        "发现新版本 v{}",
        "New version v{}",
        "新しいバージョン v{}",
        "새 버전 v{}",
        &[&version],
    )
}
fn refresh_inner(app: &AppHandle) {
    let Some(state) = app.try_state::<Services>() else {
        return;
    };
    let language = state.desktop_state().language;
    let status = state.status();
    let health = health_label(&status.health, language);
    let available_version = app
        .try_state::<UpdaterRuntime>()
        .and_then(|runtime| runtime.available_version());
    if let Some(tray) = app.tray_by_id("main") {
        let mut tooltip = format!("{} · {health}", language.product_name());
        if let Some(version) = available_version.as_deref() {
            tooltip.push('\n');
            tooltip.push_str(&update_menu_label(language, version));
        }
        let pending = state.pending_approval_count();
        if pending > 0 {
            tooltip.push('\n');
            tooltip.push_str(&crate::profile::msgf_for(
                language,
                "待审批命令：{} 条",
                "Pending approvals: {}",
                "承認待ちコマンド：{} 件",
                "승인 대기 명령: {}건",
                &[&pending],
            ));
        }
        if state.has_pending_connection_switch() {
            tooltip.push('\n');
            tooltip.push_str(language.text(
                "待确认连接方式切换：1 条",
                "Pending connection switch confirmation",
                "接続方式の切り替え確認待ち：1 件",
                "연결 방식 전환 확인 대기: 1건",
            ));
        }
        let (grant_count, has_full) = state.active_timed_grant_summary();
        if grant_count > 0 {
            tooltip.push('\n');
            if grant_count == 1 {
                tooltip.push_str(if has_full {
                    language.text(
                        "⚠ 高风险限时免审批进行中",
                        "⚠ High-risk full auto-approve active",
                        "⚠ 高リスク期限付き自動承認が有効",
                        "⚠ 고위험 시간 제한 자동 승인 활성 중",
                    )
                } else {
                    language.text(
                        "沙箱内限时免审批进行中",
                        "Sandbox timed auto-approve active",
                        "サンドボックス期限付き自動承認が有効",
                        "샌드박스 시간 제한 자동 승인 활성 중",
                    )
                });
            } else {
                let line = if has_full {
                    crate::profile::msgf_for(
                        language,
                        "⚠ 高风险限时免审批进行中（共 {} 个令牌）",
                        "⚠ High-risk full auto-approve active ({} tokens)",
                        "⚠ 高リスク期限付き自動承認が有効（計 {} トークン）",
                        "⚠ 고위험 시간 제한 자동 승인 활성 중(총 {}개 토큰)",
                        &[&grant_count],
                    )
                } else {
                    crate::profile::msgf_for(
                        language,
                        "沙箱内限时免审批进行中（共 {} 个令牌）",
                        "Sandbox timed auto-approve active ({} tokens)",
                        "サンドボックス期限付き自動承認が有効（計 {} トークン）",
                        "샌드박스 시간 제한 자동 승인 활성 중(총 {}개 토큰)",
                        &[&grant_count],
                    )
                };
                tooltip.push_str(&line);
            }
        }
        if language == Language::Chinese {
            tooltip.push('\n');
            tooltip.push_str(&status.note);
        }
        let _ = tray.set_tooltip(Some(tooltip));
    }
    let Some(items) = app.try_state::<TrayItems>() else {
        return;
    };
    let _ = items.status.set_text(crate::profile::msgf_for(
        language,
        "状态：{}",
        "Status: {}",
        "ステータス：{}",
        "상태: {}",
        &[&health],
    ));
    if let Some(version) = available_version.as_deref() {
        let _ = items.update.set_text(update_menu_label(language, version));
    }
    let _ = items.toggle.set_text(if status.enabled {
        language.text(
            "暂停连接",
            "Pause connection",
            "接続を一時停止",
            "연결 일시 중지",
        )
    } else {
        language.text("开启连接", "Start connection", "接続を開始", "연결 시작")
    });
    let _ = items.toggle.set_enabled(!matches!(
        status.health,
        Health::Starting | Health::Stopping
    ));
    let _ = items.show.set_text(language.text(
        "打开主窗口",
        "Open main window",
        "メインウィンドウを開く",
        "메인 창 열기",
    ));
    let _ = items
        .quit
        .set_text(language.text("退出", "Quit", "終了", "종료"));
    let should_show_update = available_version.is_some();
    if let Ok(mut has_update) = items.has_update_item.lock()
        && *has_update != should_show_update
        && let Some(tray) = app.tray_by_id("main")
        && let Ok(sep) = PredefinedMenuItem::separator(app)
    {
        let menu = if should_show_update {
            Menu::with_items(
                app,
                &[
                    &items.status,
                    &items.update,
                    &items.toggle,
                    &items.show,
                    &sep,
                    &items.quit,
                ],
            )
        } else {
            Menu::with_items(
                app,
                &[&items.status, &items.toggle, &items.show, &sep, &items.quit],
            )
        };
        if let Ok(menu) = menu {
            let _ = tray.set_menu(Some(menu));
            *has_update = should_show_update;
        }
    }
}

fn health_label(health: &Health, language: Language) -> &'static str {
    match health {
        Health::Up => language.text(
            "连接已配置",
            "Connection configured",
            "接続が設定済み",
            "연결 구성됨",
        ),
        Health::Degraded => {
            language.text("需要检查", "Needs attention", "確認が必要です", "확인 필요")
        }
        Health::Down => language.text(
            "文件服务异常",
            "File service error",
            "ファイルサービスエラー",
            "파일 서비스 오류",
        ),
        Health::Paused => language.text("本应用已暂停", "Paused", "一時停止済み", "일시 중지됨"),
        Health::Unknown => language.text("尚未探测", "Unchecked", "未確認", "확인 전"),
        Health::Starting => language.text("正在开启", "Starting", "開始中", "시작 중"),
        Health::Stopping => language.text("正在暂停", "Pausing", "一時停止中", "일시 중지 중"),
        Health::Conflict => language.text("端口冲突", "Port conflict", "ポートの競合", "포트 충돌"),
    }
}
pub fn show_main(app: &AppHandle) {
    let handle = app.clone();
    if let Err(error) = app.run_on_main_thread(move || {
        let Some(state) = handle.try_state::<Services>() else {
            return;
        };
        if state.exiting.load(std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        if let Err(error) = open_main(&handle) {
            state.logs.runtime_entry(
                "error",
                &crate::profile::msgf(
                    "无法打开主窗口：{}",
                    "Could not open the main window: {}",
                    "メインウィンドウを開けませんでした: {}",
                    "메인 창을 열지 못했습니다: {}",
                    &[&error],
                ),
            );
        }
    }) && let Some(state) = app.try_state::<Services>()
    {
        state.logs.runtime_entry(
            "error",
            &crate::profile::msgf(
                "无法调度主窗口：{}",
                "Could not schedule the main window: {}",
                "メインウィンドウをスケジュールできませんでした: {}",
                "메인 창을 예약하지 못했습니다: {}",
                &[&error],
            ),
        );
    }
}

pub(crate) fn open_main(app: &AppHandle) -> tauri::Result<tauri::WebviewWindow> {
    claim_window(app);
    present_main(app, true)
}

// Only windows presented automatically may disappear when a remote client
// drains the last request. A tray click, Dock reopen or focus takes ownership.
#[derive(Clone, Default)]
pub(crate) struct PromptWindow(std::sync::Arc<std::sync::atomic::AtomicBool>);

impl PromptWindow {
    pub(crate) fn requested(&self, visible: bool) {
        if !visible {
            self.0.store(true, std::sync::atomic::Ordering::Release);
        }
    }

    fn claimed(&self) {
        self.0.store(false, std::sync::atomic::Ordering::Release);
    }

    pub(crate) fn take_auto_shown(&self) -> bool {
        self.0.swap(false, std::sync::atomic::Ordering::AcqRel)
    }
}

#[test]
fn remote_drain_only_hides_an_unclaimed_auto_presentation_once() {
    let prompt = PromptWindow::default();
    prompt.requested(true);
    assert!(!prompt.take_auto_shown());
    prompt.requested(false);
    prompt.requested(true);
    assert!(prompt.take_auto_shown());
    assert!(!prompt.take_auto_shown());
    prompt.requested(false);
    prompt.clone().claimed();
    prompt.requested(true);
    assert!(!prompt.take_auto_shown());
}

pub(crate) fn claim_window(app: &AppHandle) {
    if let Some(prompt) = app.try_state::<PromptWindow>() {
        prompt.claimed();
    }
}

pub(crate) fn present_main(
    app: &AppHandle,
    interactive: bool,
) -> tauri::Result<tauri::WebviewWindow> {
    let window = if let Some(window) = app.get_webview_window("main") {
        window
    } else {
        let config = app
            .config()
            .app
            .windows
            .iter()
            .find(|window| window.label == "main")
            .expect("main window is configured");
        tauri::WebviewWindowBuilder::from_config(app, config)?
            .visible(false)
            .focused(false)
            .build()?
    };
    let state = app.state::<Services>();
    let _ = window.set_title(&state.profile.window_title(state.desktop_state().language));
    #[cfg(target_os = "macos")]
    if !interactive {
        // Do not activate the app or move an existing window across Spaces.
        if !window.is_visible()? && !window.is_minimized()? {
            let _ = window.set_visible_on_all_workspaces(true);
            let native = window.ns_window()?.cast::<objc2::runtime::AnyObject>();
            // SAFETY: the approval callbacks run on the main thread and the
            // WebviewWindow owns this NSWindow for the duration of the call.
            unsafe {
                let _: () = objc2::msg_send![native, orderFrontRegardless];
            }
            let _ = window.emit("desktop-visibility", true);
        }
        return Ok(window);
    }
    #[cfg(not(target_os = "macos"))]
    let _ = interactive;
    window.unminimize()?;
    window.show()?;
    let _ = window.emit("desktop-visibility", true);
    let _ = window.set_focus();
    Ok(window)
}

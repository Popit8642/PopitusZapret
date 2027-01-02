#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod faq;
mod license;
mod proxy;
mod strategy;

use eframe::egui::{
    self, Align2, Color32, FontId, Margin, Pos2, Rect, RichText, Rounding, Sense, Stroke, Vec2,
};
use license::LicensePayload;
use proxy::ProxyBridge;
use std::f32::consts::TAU;
use std::path::PathBuf;
use std::process::Child;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

// Palette
const BG_DEEP: Color32 = Color32::from_rgb(13, 15, 24);
const BG_HEADER: Color32 = Color32::from_rgb(18, 21, 33);
const BG_CARD: Color32 = Color32::from_rgb(23, 27, 42);
const BG_CARD_ALT: Color32 = Color32::from_rgb(30, 35, 54);
const BORDER_SUBTLE: Color32 = Color32::from_rgb(44, 50, 74);

const TEXT_PRIMARY: Color32 = Color32::from_rgb(242, 245, 255);
const TEXT_SECONDARY: Color32 = Color32::from_rgb(154, 163, 192);
const TEXT_MUTED: Color32 = Color32::from_rgb(112, 121, 150);

const ACCENT_INDIGO: Color32 = Color32::from_rgb(108, 114, 255);
const ACCENT_INDIGO_BRIGHT: Color32 = Color32::from_rgb(142, 148, 255);
const ACCENT_GREEN: Color32 = Color32::from_rgb(34, 197, 94);
const ACCENT_GREEN_BRIGHT: Color32 = Color32::from_rgb(74, 222, 128);
const ACCENT_AMBER: Color32 = Color32::from_rgb(245, 158, 11);
const ACCENT_AMBER_BRIGHT: Color32 = Color32::from_rgb(252, 211, 77);
const ACCENT_RED: Color32 = Color32::from_rgb(239, 68, 68);
const ACCENT_GOLD: Color32 = Color32::from_rgb(234, 179, 8);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Main,
    Faq,
    Authors,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BypassMode {
    Free,
    Pro,
}

#[derive(Debug, Clone)]
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
enum ConnectionState {
    Disconnected,
    Searching {
        current_index: usize,
        total: usize,
        strategy_name: String,
    },
    ConnectingProxy,
    ConnectedFree {
        strategy_name: String,
        connected_at: Instant,
    },
    ConnectedPro {
        local_port: u16,
        connected_at: Instant,
        check: proxy::ProxyCheck,
    },
    Error(String),
}

struct PopitusApp {
    active_tab: Tab,
    mode: BypassMode,
    base_dir: Option<PathBuf>,
    strategies_count: usize,
    saved_strategy: Option<String>,
    active_license: Option<LicensePayload>,
    key_input: String,
    key_error: Option<String>,
    editing_key: bool,
    state: Arc<Mutex<ConnectionState>>,
    child_proc: Arc<Mutex<Option<Child>>>,
    proxy_bridge: Arc<Mutex<Option<ProxyBridge>>>,
    cancel_flag: Arc<AtomicBool>,
    copied_notice: Option<Instant>,
}

impl PopitusApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        configure_theme(&cc.egui_ctx);
        let base_dir = strategy::find_base_dir();
        let (strategies_count, saved_strategy) = match &base_dir {
            Some(dir) => (
                strategy::load_strategies(dir, None).len(),
                strategy::load_saved_strategy(dir),
            ),
            None => (0, None),
        };
        let key_dir = base_dir.clone().or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        });
        let (active_license, key_error) = match key_dir.as_deref().and_then(license::load_saved_key)
        {
            Some(raw) => match license::verify_key(&raw) {
                Ok(p) => (Some(p), None),
                Err(e) => (None, Some(e)),
            },
            None => (None, None),
        };

        Self {
            active_tab: Tab::Main,
            mode: BypassMode::Free,
            base_dir,
            strategies_count,
            saved_strategy,
            active_license,
            key_input: String::new(),
            key_error,
            editing_key: false,
            state: Arc::new(Mutex::new(ConnectionState::Disconnected)),
            child_proc: Arc::new(Mutex::new(None)),
            proxy_bridge: Arc::new(Mutex::new(None)),
            cancel_flag: Arc::new(AtomicBool::new(false)),
            copied_notice: None,
        }
    }

    fn data_dir(&self) -> Option<PathBuf> {
        self.base_dir.clone().or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        })
    }

    fn activate_key(&mut self) {
        let raw = self.key_input.trim().to_string();
        if raw.is_empty() {
            self.key_error = Some("Вставьте ключ доступа в поле выше.".to_string());
            return;
        }
        match license::verify_key(&raw) {
            Ok(payload) => {
                if let Some(dir) = self.data_dir() {
                    let _ = license::save_key(&dir, &raw);
                }
                self.active_license = Some(payload);
                self.key_error = None;
                self.key_input.clear();
                self.editing_key = false;
            }
            Err(e) => {
                self.key_error = Some(e);
            }
        }
    }

    fn start_free_bypass(&mut self, ctx: egui::Context, skip_current: Option<String>) {
        self.stop_all();

        let Some(base_dir) = self.base_dir.clone() else {
            if let Ok(mut st) = self.state.lock() {
                *st = ConnectionState::Error(
                    "Не найдены файлы zapret (папки bin и lists). Запускайте PopitusZapret из папки с программой."
                        .to_string(),
                );
            }
            return;
        };

        let strategies = strategy::load_strategies(&base_dir, skip_current.as_deref());
        self.strategies_count = strategies.len();
        if strategies.is_empty() {
            if let Ok(mut st) = self.state.lock() {
                *st = ConnectionState::Error(
                    "Не найдены файлы стратегий (general*.bat) рядом с программой.".to_string(),
                );
            }
            return;
        }

        self.cancel_flag.store(false, Ordering::SeqCst);
        let cancel = Arc::clone(&self.cancel_flag);
        let state = Arc::clone(&self.state);
        let child_proc = Arc::clone(&self.child_proc);

        if let Ok(mut st) = state.lock() {
            *st = ConnectionState::Searching {
                current_index: 1,
                total: strategies.len(),
                strategy_name: strategies[0].name.clone(),
            };
        }
        ctx.request_repaint();

        thread::spawn(move || {
            strategy::ensure_user_lists(&base_dir);
            strategy::enable_tcp_timestamps();

            #[cfg(not(target_os = "windows"))]
            {
                let _ = (child_proc, skip_current);
                for (idx, strat) in strategies.iter().take(2).enumerate() {
                    if cancel.load(Ordering::Relaxed) {
                        if let Ok(mut st) = state.lock() {
                            *st = ConnectionState::Disconnected;
                        }
                        ctx.request_repaint();
                        return;
                    }
                    if let Ok(mut st) = state.lock() {
                        *st = ConnectionState::Searching {
                            current_index: idx + 1,
                            total: strategies.len(),
                            strategy_name: strat.name.clone(),
                        };
                    }
                    ctx.request_repaint();
                    thread::sleep(Duration::from_millis(650));
                }
                if let Ok(mut st) = state.lock() {
                    *st = ConnectionState::Error(
                        "Режим предпросмотра на Linux: драйвер WinDivert и winws2.exe работают только на Windows."
                            .to_string(),
                    );
                }
                ctx.request_repaint();
                return;
            }

            #[cfg(target_os = "windows")]
            {
                let total = strategies.len();
                let mut spawn_errors = 0usize;

                for (idx, strat) in strategies.iter().enumerate() {
                    if cancel.load(Ordering::Relaxed) {
                        strategy::stop_process(&child_proc);
                        if let Ok(mut st) = state.lock() {
                            *st = ConnectionState::Disconnected;
                        }
                        ctx.request_repaint();
                        return;
                    }

                    if let Ok(mut st) = state.lock() {
                        *st = ConnectionState::Searching {
                            current_index: idx + 1,
                            total,
                            strategy_name: strat.name.clone(),
                        };
                    }
                    ctx.request_repaint();

                    strategy::stop_process(&child_proc);

                    let mut child = match strategy::spawn_winws(&base_dir, strat) {
                        Ok(c) => c,
                        Err(_) => {
                            spawn_errors += 1;
                            continue;
                        }
                    };

                    thread::sleep(Duration::from_millis(750));

                    if let Ok(Some(_exit_status)) = child.try_wait() {
                        spawn_errors += 1;
                        continue;
                    }

                    if let Ok(mut guard) = child_proc.lock() {
                        *guard = Some(child);
                    }

                    if strategy::test_youtube_connectivity(&cancel) {
                        strategy::save_strategy(&base_dir, &strat.name);
                        if let Ok(mut st) = state.lock() {
                            *st = ConnectionState::ConnectedFree {
                                strategy_name: strat.name.clone(),
                                connected_at: Instant::now(),
                            };
                        }
                        ctx.request_repaint();
                        return;
                    }

                    strategy::stop_process(&child_proc);
                }

                if cancel.load(Ordering::Relaxed) {
                    if let Ok(mut st) = state.lock() {
                        *st = ConnectionState::Disconnected;
                    }
                } else {
                    let msg = if spawn_errors == total {
                        "Не удалось запустить winws2.exe. Проверьте права администратора и исключения антивируса (см. вкладку FAQ)."
                            .to_string()
                    } else {
                        "Ни одна стратегия не смогла подключиться к YouTube. Проверьте Безопасный DNS и раздел FAQ."
                            .to_string()
                    };
                    if let Ok(mut st) = state.lock() {
                        *st = ConnectionState::Error(msg);
                    }
                }
                ctx.request_repaint();
            }
        });
    }

    fn start_pro_proxy(&mut self, ctx: egui::Context) {
        self.stop_all();

        let Some(lic) = self.active_license.clone() else {
            return;
        };
        if lic.is_expired() {
            self.active_license = None;
            self.key_error = Some(
                "Срок действия ключа истёк. Напишите @Pop_it016 в Telegram для продления (40 руб./мес)."
                    .to_string(),
            );
            return;
        }

        self.cancel_flag.store(false, Ordering::SeqCst);
        let cancel = Arc::clone(&self.cancel_flag);
        let state = Arc::clone(&self.state);
        let proxy_slot = Arc::clone(&self.proxy_bridge);

        if let Ok(mut st) = state.lock() {
            *st = ConnectionState::ConnectingProxy;
        }
        ctx.request_repaint();

        thread::spawn(move || {
            let bridge = match ProxyBridge::start(lic.proxy.clone()) {
                Ok(b) => b,
                Err(e) => {
                    if let Ok(mut st) = state.lock() {
                        *st = ConnectionState::Error(format!(
                            "Не удалось запустить локальный прокси-мост: {e}"
                        ));
                    }
                    ctx.request_repaint();
                    return;
                }
            };

            let local_port = bridge.local_port;
            if let Ok(mut guard) = proxy_slot.lock() {
                *guard = Some(bridge);
            }

            if cancel.load(Ordering::Relaxed) {
                if let Ok(mut guard) = proxy_slot.lock() {
                    *guard = None;
                }
                if let Ok(mut st) = state.lock() {
                    *st = ConnectionState::Disconnected;
                }
                ctx.request_repaint();
                return;
            }

            let check = match proxy::test_proxy_connectivity(local_port) {
                Ok(c) => c,
                Err(err) => {
                    if let Ok(mut guard) = proxy_slot.lock() {
                        *guard = None;
                    }
                    if !cancel.load(Ordering::Relaxed) {
                        if let Ok(mut st) = state.lock() {
                            *st = ConnectionState::Error(err);
                        }
                    }
                    ctx.request_repaint();
                    return;
                }
            };

            if cancel.load(Ordering::Relaxed) {
                if let Ok(mut guard) = proxy_slot.lock() {
                    *guard = None;
                }
                if let Ok(mut st) = state.lock() {
                    *st = ConnectionState::Disconnected;
                }
                ctx.request_repaint();
                return;
            }

            if let Err(e) = proxy::enable_system_proxy(local_port) {
                if let Ok(mut guard) = proxy_slot.lock() {
                    *guard = None;
                }
                if let Ok(mut st) = state.lock() {
                    *st = ConnectionState::Error(format!(
                        "Не удалось включить системный прокси: {e}"
                    ));
                }
                ctx.request_repaint();
                return;
            }

            if let Ok(mut st) = state.lock() {
                *st = ConnectionState::ConnectedPro {
                    local_port,
                    connected_at: Instant::now(),
                    check,
                };
            }
            ctx.request_repaint();
        });
    }

    fn stop_all(&mut self) {
        self.cancel_flag.store(true, Ordering::SeqCst);
        strategy::stop_process(&self.child_proc);

        let had_proxy = if let Ok(mut guard) = self.proxy_bridge.lock() {
            guard.take().is_some()
        } else {
            false
        };
        if had_proxy {
            proxy::disable_system_proxy();
        }

        if let Ok(mut st) = self.state.lock() {
            *st = ConnectionState::Disconnected;
        }
        if let Some(dir) = &self.base_dir {
            self.saved_strategy = strategy::load_saved_strategy(dir);
        }
    }

    fn render_top_nav(&mut self, ui: &mut egui::Ui) {
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.add_space(14.0);

            let (logo_rect, _) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::hover());
            paint_brand_emblem(ui.painter(), logo_rect, ACCENT_INDIGO);

            ui.add_space(4.0);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.label(
                    RichText::new("PopitusZapret")
                        .size(16.0)
                        .strong()
                        .color(TEXT_PRIMARY),
                );
                ui.label(
                    RichText::new("YouTube & ChatGPT")
                        .size(10.5)
                        .color(TEXT_MUTED),
                );
            });

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(14.0);

                egui::Frame::none()
                    .fill(BG_DEEP)
                    .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .rounding(Rounding::same(10.0))
                    .inner_margin(Margin::same(3.0))
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.x = 3.0;
                        self.tab_button(ui, Tab::Authors, "Авторы");
                        self.tab_button(ui, Tab::Faq, "FAQ");
                        self.tab_button(ui, Tab::Main, "Главная");
                    });
            });
        });
        ui.add_space(8.0);
    }

    fn tab_button(&mut self, ui: &mut egui::Ui, tab: Tab, label: &str) {
        let selected = self.active_tab == tab;
        let fill = if selected {
            ACCENT_INDIGO
        } else {
            Color32::TRANSPARENT
        };
        let text_color = if selected {
            Color32::WHITE
        } else {
            TEXT_SECONDARY
        };

        let btn = egui::Button::new(RichText::new(label).size(13.0).strong().color(text_color))
            .fill(fill)
            .stroke(Stroke::NONE)
            .rounding(Rounding::same(7.0))
            .min_size(Vec2::new(66.0, 26.0));

        if ui.add(btn).clicked() {
            self.active_tab = tab;
        }
    }

    fn render_mode_switcher(&mut self, ui: &mut egui::Ui) {
        let total_w = 404.0;
        let half_w = (total_w - 10.0) * 0.5;

        ui.allocate_ui(Vec2::new(total_w, 38.0), |ui| {
            egui::Frame::none()
                .fill(BG_CARD)
                .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                .rounding(Rounding::same(12.0))
                .inner_margin(Margin::same(4.0))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;

                        let free_sel = self.mode == BypassMode::Free;
                        let free_btn = egui::Button::new(
                            RichText::new("Бесплатный (YouTube)")
                                .size(12.5)
                                .strong()
                                .color(if free_sel { Color32::WHITE } else { TEXT_SECONDARY }),
                        )
                        .fill(if free_sel {
                            ACCENT_INDIGO
                        } else {
                            Color32::TRANSPARENT
                        })
                        .stroke(Stroke::NONE)
                        .rounding(Rounding::same(8.0))
                        .min_size(Vec2::new(half_w, 30.0));

                        if ui.add(free_btn).clicked() && self.mode != BypassMode::Free {
                            self.stop_all();
                            self.mode = BypassMode::Free;
                            self.editing_key = false;
                        }

                        let pro_sel = self.mode == BypassMode::Pro;
                        let pro_label = if self.active_license.is_some() {
                            "Прокси Pro (YT + GPT)"
                        } else {
                            "Прокси Pro • 40 руб."
                        };
                        let pro_btn = egui::Button::new(
                            RichText::new(pro_label).size(12.5).strong().color(if pro_sel {
                                Color32::from_rgb(20, 16, 6)
                            } else {
                                ACCENT_AMBER_BRIGHT
                            }),
                        )
                        .fill(if pro_sel {
                            ACCENT_GOLD
                        } else {
                            Color32::TRANSPARENT
                        })
                        .stroke(Stroke::NONE)
                        .rounding(Rounding::same(8.0))
                        .min_size(Vec2::new(half_w, 30.0));

                        if ui.add(pro_btn).clicked() && self.mode != BypassMode::Pro {
                            self.stop_all();
                            self.mode = BypassMode::Pro;
                        }
                    });
                });
        });
    }

    fn render_pro_activation_card(&mut self, ui: &mut egui::Ui) {
        let card_width = 404.0;

        ui.add_space(16.0);

        egui::Frame::none()
            .fill(BG_CARD)
            .stroke(Stroke::new(1.0_f32, with_alpha(ACCENT_GOLD, 110)))
            .rounding(Rounding::same(16.0))
            .inner_margin(Margin::symmetric(20.0, 18.0))
            .show(ui, |ui| {
                ui.set_min_width(card_width - 40.0);
                ui.set_max_width(card_width - 40.0);
                ui.with_layout(egui::Layout::top_down(egui::Align::LEFT), |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("Прокси Pro")
                                .size(19.0)
                                .strong()
                                .color(ACCENT_AMBER_BRIGHT),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            egui::Frame::none()
                                .fill(with_alpha(ACCENT_GOLD, 35))
                                .rounding(Rounding::same(8.0))
                                .inner_margin(Margin::symmetric(10.0, 3.0))
                                .show(ui, |ui| {
                                    ui.label(
                                        RichText::new("40 руб. / мес")
                                            .size(12.5)
                                            .strong()
                                            .color(ACCENT_AMBER_BRIGHT),
                                    );
                                });
                        });
                    });

                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(
                            "Быстрый зарубежный прокси для ChatGPT, YouTube и других недоступных сервисов. Работает сразу во всех браузерах.",
                        )
                        .size(12.5)
                        .color(TEXT_SECONDARY),
                    );

                    ui.add_space(14.0);
                    ui.separator();
                    ui.add_space(12.0);

                    ui.label(
                        RichText::new("Как получить ключ доступа:")
                            .size(13.0)
                            .strong()
                            .color(TEXT_PRIMARY),
                    );
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        ui.label(
                            RichText::new("1. Напишите в Telegram")
                                .size(12.5)
                                .color(TEXT_SECONDARY),
                        );
                        ui.hyperlink_to(
                            RichText::new("@Pop_it016")
                                .size(12.5)
                                .strong()
                                .color(ACCENT_INDIGO_BRIGHT),
                            "https://t.me/Pop_it016",
                        );
                        ui.label(
                            RichText::new("для оплаты 40 руб./мес.")
                                .size(12.5)
                                .color(TEXT_SECONDARY),
                        );
                    });
                    ui.label(
                        RichText::new("2. Вставьте полученный ключ доступа в поле ниже:")
                            .size(12.5)
                            .color(TEXT_SECONDARY),
                    );

                    ui.add_space(12.0);

                    let edit = egui::TextEdit::singleline(&mut self.key_input)
                        .hint_text("POPITUS-...")
                        .desired_width(f32::INFINITY)
                        .margin(Margin::symmetric(10.0, 8.0));
                    let resp = ui.add(edit);
                    if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        self.activate_key();
                    }

                    if let Some(err) = &self.key_error {
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(err)
                                .size(12.0)
                                .color(Color32::from_rgb(252, 165, 165)),
                        );
                    }

                    ui.add_space(12.0);

                    ui.horizontal(|ui| {
                        let activate_btn = egui::Button::new(
                            RichText::new("Активировать доступ")
                                .size(13.5)
                                .strong()
                                .color(Color32::from_rgb(20, 16, 6)),
                        )
                        .fill(ACCENT_GOLD)
                        .rounding(Rounding::same(9.0))
                        .min_size(Vec2::new(
                            if self.active_license.is_some() {
                                210.0
                            } else {
                                ui.available_width()
                            },
                            36.0,
                        ));

                        if ui.add(activate_btn).clicked() {
                            self.activate_key();
                        }

                        if self.active_license.is_some() {
                            let cancel_btn = egui::Button::new(
                                RichText::new("Отмена").size(13.0).color(TEXT_SECONDARY),
                            )
                            .fill(BG_CARD_ALT)
                            .rounding(Rounding::same(9.0))
                            .min_size(Vec2::new(ui.available_width(), 36.0));
                            if ui.add(cancel_btn).clicked() {
                                self.editing_key = false;
                                self.key_error = None;
                            }
                        }
                    });
                });
            });
    }

    fn render_main_tab(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let current_state = self
            .state
            .lock()
            .map(|s| s.clone())
            .unwrap_or(ConnectionState::Disconnected);

        let time = ui.input(|i| i.time) as f32;
        let is_pro = self.mode == BypassMode::Pro;

        ui.vertical_centered(|ui| {
            let extra_space = ((ui.available_height() - 560.0) * 0.35).max(14.0);
            ui.add_space(extra_space);

            // Mode switcher (Free YouTube vs Pro Proxy)
            self.render_mode_switcher(ui);

            // If Pro mode selected and no valid license (or editing key), show activation card
            if is_pro && (self.active_license.is_none() || self.editing_key) {
                self.render_pro_activation_card(ui);
                return;
            }

            ui.add_space(14.0);

            let (primary_color, bright_color, badge_text, btn_label) = match &current_state {
                ConnectionState::Disconnected => {
                    if is_pro {
                        (
                            ACCENT_GOLD,
                            ACCENT_AMBER_BRIGHT,
                            "PRO ГОТОВ К ЗАПУСКУ",
                            "ВКЛЮЧИТЬ PRO",
                        )
                    } else {
                        (
                            ACCENT_INDIGO,
                            ACCENT_INDIGO_BRIGHT,
                            "ГОТОВ К ЗАПУСКУ",
                            "ВКЛЮЧИТЬ",
                        )
                    }
                }
                ConnectionState::Searching { .. } => (
                    ACCENT_AMBER,
                    ACCENT_AMBER_BRIGHT,
                    "ПОДБОР СТРАТЕГИИ",
                    "ОТМЕНА",
                ),
                ConnectionState::ConnectingProxy => (
                    ACCENT_AMBER,
                    ACCENT_AMBER_BRIGHT,
                    "ПОДКЛЮЧЕНИЕ ПРОКСИ",
                    "ОТМЕНА",
                ),
                ConnectionState::ConnectedFree { .. } => (
                    ACCENT_GREEN,
                    ACCENT_GREEN_BRIGHT,
                    "ОБХОД АКТИВЕН",
                    "ВЫКЛЮЧИТЬ",
                ),
                ConnectionState::ConnectedPro { .. } => (
                    ACCENT_GREEN,
                    ACCENT_GREEN_BRIGHT,
                    "ПРОКСИ PRO АКТИВЕН",
                    "ВЫКЛЮЧИТЬ",
                ),
                ConnectionState::Error(_) => (ACCENT_RED, ACCENT_RED, "ОШИБКА", "ПОВТОРИТЬ"),
            };

            let is_busy = matches!(
                current_state,
                ConnectionState::Searching { .. } | ConnectionState::ConnectingProxy
            );
            let is_connected = matches!(
                current_state,
                ConnectionState::ConnectedFree { .. } | ConnectionState::ConnectedPro { .. }
            );

            if is_busy || is_connected {
                ctx.request_repaint();
            }

            // Centered status pill badge
            {
                let font = FontId::proportional(11.5);
                let galley = ui
                    .painter()
                    .layout_no_wrap(badge_text.to_string(), font, bright_color);
                let pill_size = Vec2::new(galley.size().x + 38.0, 26.0);
                let (pill_rect, _) = ui.allocate_exact_size(pill_size, Sense::hover());
                let p = ui.painter();
                p.rect_filled(pill_rect, Rounding::same(13.0), with_alpha(primary_color, 26));
                p.rect_stroke(
                    pill_rect,
                    Rounding::same(13.0),
                    Stroke::new(1.0_f32, with_alpha(primary_color, 95)),
                );
                let dot_center = Pos2::new(pill_rect.left() + 14.0, pill_rect.center().y);
                p.circle_filled(dot_center, 3.8, bright_color);
                let text_pos = Pos2::new(
                    pill_rect.left() + 24.0,
                    pill_rect.center().y - galley.size().y * 0.5,
                );
                p.galley(text_pos, galley, bright_color);
            }

            ui.add_space(10.0);

            // Hero Power Button
            let area_size = Vec2::splat(214.0);
            let (rect, response) = ui.allocate_exact_size(area_size, Sense::click());
            let center = rect.center();
            let painter = ui.painter();

            let hovered = response.hovered();
            let pressed = response.is_pointer_button_down_on();
            let hover_t = ctx.animate_bool_with_time(
                egui::Id::new("power_btn_hover"),
                hovered,
                0.15,
            );
            let press_t = ctx.animate_bool_with_time(
                egui::Id::new("power_btn_press"),
                pressed,
                0.08,
            );

            let breathe = if is_connected {
                (time * 2.0).sin() * 0.5 + 0.5
            } else if is_busy {
                (time * 3.5).sin() * 0.5 + 0.5
            } else {
                hover_t * 0.6
            };

            let outer_glow_r = 96.0 + breathe * 6.0;
            let mid_glow_r = 83.0 + breathe * 3.0;
            painter.circle_filled(center, outer_glow_r, with_alpha(primary_color, 14));
            painter.circle_filled(center, mid_glow_r, with_alpha(primary_color, 26));

            if is_busy {
                paint_arc(
                    painter,
                    center,
                    84.0,
                    time * 3.2,
                    time * 3.2 + TAU * 0.35,
                    Stroke::new(3.0_f32, bright_color),
                );
                paint_arc(
                    painter,
                    center,
                    84.0,
                    time * 3.2 + TAU * 0.5,
                    time * 3.2 + TAU * 0.68,
                    Stroke::new(2.0_f32, with_alpha(bright_color, 130)),
                );
            } else if is_connected {
                paint_smooth_ring(
                    painter,
                    center,
                    85.0 + breathe * 3.0,
                    Stroke::new(1.5_f32, with_alpha(bright_color, 85)),
                );
            } else {
                paint_smooth_ring(
                    painter,
                    center,
                    84.0 + hover_t * 2.0,
                    Stroke::new(
                        1.2_f32,
                        with_alpha(bright_color, 45 + (hover_t * 50.0) as u8),
                    ),
                );
            }

            let btn_radius = 70.0 + hover_t * 2.5 - press_t * 3.0;
            let disc_fill = blend(primary_color, Color32::WHITE, hover_t * 0.10 - press_t * 0.05);
            let fg_on_btn = if is_pro && matches!(current_state, ConnectionState::Disconnected) {
                Color32::from_rgb(24, 18, 6)
            } else {
                Color32::WHITE
            };

            painter.circle_filled(center, btn_radius, disc_fill);
            paint_smooth_ring(
                painter,
                center,
                btn_radius,
                Stroke::new(2.0_f32, with_alpha(bright_color, 220)),
            );
            paint_smooth_ring(
                painter,
                center,
                btn_radius - 5.0,
                Stroke::new(1.0_f32, with_alpha(Color32::WHITE, 42)),
            );

            let icon_center = Pos2::new(center.x, center.y - 12.0);
            paint_power_icon(painter, icon_center, 18.0, fg_on_btn);

            painter.text(
                Pos2::new(center.x, center.y + 25.0),
                Align2::CENTER_CENTER,
                btn_label,
                FontId::proportional(13.5),
                fg_on_btn,
            );

            if hovered {
                ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
            }

            if response.clicked() {
                match &current_state {
                    ConnectionState::Disconnected | ConnectionState::Error(_) => {
                        if is_pro {
                            self.start_pro_proxy(ctx.clone());
                        } else {
                            self.start_free_bypass(ctx.clone(), None);
                        }
                    }
                    _ => {
                        self.stop_all();
                    }
                }
            }

            ui.add_space(8.0);

            // Status details card
            let card_width = 404.0;
            egui::Frame::none()
                .fill(BG_CARD)
                .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                .rounding(Rounding::same(14.0))
                .inner_margin(Margin::symmetric(16.0, 14.0))
                .show(ui, |ui| {
                    ui.set_min_width(card_width - 32.0);
                    ui.set_max_width(card_width - 32.0);

                    match &current_state {
                        ConnectionState::Disconnected => {
                            if is_pro {
                                ui.label(
                                    RichText::new("Прокси Pro готов к подключению")
                                        .size(15.0)
                                        .strong()
                                        .color(TEXT_PRIMARY),
                                );
                                ui.add_space(4.0);
                                ui.label(
                                    RichText::new(
                                        "YouTube, ChatGPT и зарубежные сайты заработают сразу после включения.",
                                    )
                                    .size(12.5)
                                    .color(TEXT_SECONDARY),
                                );
                                ui.add_space(8.0);
                                ui.horizontal(|ui| {
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new("Сменить / продлить ключ")
                                                    .size(12.0)
                                                    .color(ACCENT_INDIGO_BRIGHT),
                                            )
                                            .fill(BG_CARD_ALT)
                                            .rounding(Rounding::same(6.0)),
                                        )
                                        .clicked()
                                    {
                                        self.editing_key = true;
                                        self.key_error = None;
                                    }
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new("Удалить ключ")
                                                    .size(12.0)
                                                    .color(TEXT_MUTED),
                                            )
                                            .fill(Color32::TRANSPARENT),
                                        )
                                        .clicked()
                                    {
                                        if let Some(dir) = self.data_dir() {
                                            license::delete_saved_key(&dir);
                                        }
                                        self.active_license = None;
                                    }
                                });
                            } else {
                                ui.label(
                                    RichText::new("YouTube готов к ускорению")
                                        .size(15.0)
                                        .strong()
                                        .color(TEXT_PRIMARY),
                                );
                                ui.add_space(4.0);
                                let hint = match &self.saved_strategy {
                                    Some(saved) => format!(
                                        "Нажмите кнопку — сначала проверится сохранённая стратегия ({saved})."
                                    ),
                                    None => "Нажмите кнопку — программа сама найдёт рабочую стратегию для вашего провайдера."
                                        .to_string(),
                                };
                                ui.label(RichText::new(hint).size(12.5).color(TEXT_SECONDARY));
                            }
                        }
                        ConnectionState::Searching {
                            current_index,
                            total,
                            strategy_name,
                        } => {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label(
                                    RichText::new(format!(
                                        "Проверяем стратегию {current_index} из {total}"
                                    ))
                                    .size(14.5)
                                    .strong()
                                    .color(ACCENT_AMBER_BRIGHT),
                                );
                            });
                            ui.add_space(6.0);
                            let progress = (*current_index as f32) / (*total.max(&1) as f32);
                            let bar = egui::ProgressBar::new(progress)
                                .desired_height(6.0)
                                .fill(ACCENT_AMBER)
                                .rounding(Rounding::same(3.0));
                            ui.add(bar);
                            ui.add_space(6.0);
                            ui.label(
                                RichText::new(format!("Текущий конфиг: {strategy_name}"))
                                    .size(12.0)
                                    .color(TEXT_SECONDARY),
                            );
                        }
                        ConnectionState::ConnectingProxy => {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label(
                                    RichText::new("Подключаемся к прокси-серверу...")
                                        .size(14.5)
                                        .strong()
                                        .color(ACCENT_AMBER_BRIGHT),
                                );
                            });
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new("Проверяем соединение и настраиваем прокси Windows.")
                                    .size(12.0)
                                    .color(TEXT_SECONDARY),
                            );
                        }
                        ConnectionState::ConnectedFree { strategy_name, .. } => {
                            ui.label(
                                RichText::new("Подключено • YouTube доступен")
                                    .size(15.0)
                                    .strong()
                                    .color(ACCENT_GREEN_BRIGHT),
                            );
                            ui.add_space(2.0);
                            ui.label(
                                RichText::new(format!("Стратегия: {strategy_name}"))
                                    .size(12.5)
                                    .color(TEXT_SECONDARY),
                            );
                            ui.add_space(10.0);
                            let retry_btn = egui::Button::new(
                                RichText::new("Подобрать другую стратегию")
                                    .size(12.5)
                                    .strong()
                                    .color(ACCENT_INDIGO_BRIGHT),
                            )
                            .fill(BG_CARD_ALT)
                            .stroke(Stroke::new(1.0_f32, with_alpha(ACCENT_INDIGO, 100)))
                            .rounding(Rounding::same(8.0))
                            .min_size(Vec2::new(ui.available_width(), 30.0));

                            if ui.add(retry_btn).clicked() {
                                self.start_free_bypass(ctx.clone(), Some(strategy_name.clone()));
                            }
                        }
                        ConnectionState::ConnectedPro {
                            local_port, check, ..
                        } => {
                            let title = match (check.chatgpt, check.youtube) {
                                (true, true) => "Прокси Pro активен • YouTube + ChatGPT",
                                (true, false) => "Прокси Pro активен • ChatGPT доступен",
                                _ => "Прокси Pro активен • YouTube доступен",
                            };
                            ui.label(
                                RichText::new(title)
                                    .size(15.0)
                                    .strong()
                                    .color(ACCENT_GREEN_BRIGHT),
                            );
                            if !check.youtube {
                                ui.add_space(4.0);
                                ui.label(
                                    RichText::new("YouTube через прокси не ответил — для YouTube используйте Бесплатный режим.")
                                        .size(12.0)
                                        .color(ACCENT_AMBER_BRIGHT),
                                );
                            }
                            ui.add_space(4.0);
                            #[cfg(target_os = "windows")]
                            ui.label(
                                RichText::new(format!(
                                    "Системный прокси включён (127.0.0.1:{local_port}). Выключится автоматически при закрытии."
                                ))
                                .size(12.0)
                                .color(TEXT_SECONDARY),
                            );
                            #[cfg(not(target_os = "windows"))]
                            ui.label(
                                RichText::new(format!(
                                    "Локальный прокси-мост запущен на 127.0.0.1:{local_port} (на Windows прописывается в систему автоматически)."
                                ))
                                .size(12.0)
                                .color(TEXT_SECONDARY),
                            );
                        }
                        ConnectionState::Error(err) => {
                            ui.label(
                                RichText::new("Не удалось подключиться")
                                    .size(14.5)
                                    .strong()
                                    .color(Color32::from_rgb(252, 165, 165)),
                            );
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(err)
                                    .size(12.5)
                                    .color(Color32::from_rgb(230, 200, 205)),
                            );
                        }
                    }
                });

            ui.add_space(12.0);

            // 3 dashboard metric tiles
            let session_text = match &current_state {
                ConnectionState::ConnectedFree { connected_at, .. }
                | ConnectionState::ConnectedPro { connected_at, .. } => {
                    let secs = connected_at.elapsed().as_secs();
                    format!("{:02}:{:02}:{:02}", secs / 3600, (secs % 3600) / 60, secs % 60)
                }
                ConnectionState::Searching { .. } | ConnectionState::ConnectingProxy => {
                    "Подключение".to_string()
                }
                _ => "Ожидание".to_string(),
            };

            let (mid_label, mid_val, mid_color) = if is_pro {
                let days = self
                    .active_license
                    .as_ref()
                    .map(|l| format!("{} дн.", l.remaining_days()))
                    .unwrap_or_else(|| "—".to_string());
                ("Подписка", days, ACCENT_AMBER_BRIGHT)
            } else {
                let count = if self.strategies_count > 0 {
                    format!("{} шт.", self.strategies_count)
                } else {
                    "—".to_string()
                };
                ("Стратегий", count, ACCENT_INDIGO_BRIGHT)
            };

            ui.allocate_ui(Vec2::new(card_width, 64.0), |ui| {
                ui.columns(3, |cols| {
                    render_metric_tile(
                        &mut cols[0],
                        "Сервис",
                        if is_pro { "YT + GPT" } else { "YouTube" },
                        if is_pro {
                            ACCENT_GREEN_BRIGHT
                        } else {
                            ACCENT_RED
                        },
                    );
                    render_metric_tile(&mut cols[1], mid_label, &mid_val, mid_color);
                    render_metric_tile(
                        &mut cols[2],
                        "Сессия",
                        &session_text,
                        if is_connected {
                            ACCENT_GREEN_BRIGHT
                        } else {
                            TEXT_PRIMARY
                        },
                    );
                });
            });

            ui.add_space(12.0);

            // Bottom tip pill
            egui::Frame::none()
                .fill(with_alpha(BG_CARD, 200))
                .stroke(Stroke::new(1.0_f32, with_alpha(BORDER_SUBTLE, 140)))
                .rounding(Rounding::same(10.0))
                .inner_margin(Margin::symmetric(14.0, 9.0))
                .show(ui, |ui| {
                    ui.set_min_width(card_width - 28.0);
                    ui.set_max_width(card_width - 28.0);
                    ui.horizontal(|ui| {
                        let tip = if is_pro {
                            "Pro: YouTube, ChatGPT и другие сервисы."
                        } else {
                            "Совет: включите Secure DNS."
                        };
                        ui.label(RichText::new(tip).size(11.5).color(TEXT_SECONDARY));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let link = ui.add(
                                egui::Button::new(
                                    RichText::new("Открыть FAQ")
                                        .size(11.5)
                                        .strong()
                                        .color(ACCENT_INDIGO_BRIGHT),
                                )
                                .fill(Color32::TRANSPARENT)
                                .stroke(Stroke::NONE),
                            );
                            if link.clicked() {
                                self.active_tab = Tab::Faq;
                            }
                        });
                    });
                });
        });
    }

    fn render_faq_tab(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add_space(12.0);
                egui::Frame::none()
                    .inner_margin(Margin::symmetric(16.0, 0.0))
                    .show(ui, |ui| {
                        egui::Frame::none()
                            .fill(with_alpha(ACCENT_INDIGO, 22))
                            .stroke(Stroke::new(1.0_f32, with_alpha(ACCENT_INDIGO, 70)))
                            .rounding(Rounding::same(12.0))
                            .inner_margin(Margin::symmetric(16.0, 12.0))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.label(
                                    RichText::new("Помощь и ответы на вопросы")
                                        .size(17.5)
                                        .strong()
                                        .color(TEXT_PRIMARY),
                                );
                                ui.add_space(2.0);
                                ui.label(
                                    RichText::new(
                                        "Краткая инструкция на основе официального README zapret-discord-youtube",
                                    )
                                    .size(12.0)
                                    .color(TEXT_SECONDARY),
                                );
                            });

                        ui.add_space(12.0);

                        for (idx, item) in faq::FAQ_ITEMS.iter().enumerate() {
                            egui::Frame::none()
                                .fill(BG_CARD)
                                .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                                .rounding(Rounding::same(12.0))
                                .inner_margin(Margin::symmetric(14.0, 11.0))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    let title = format!("{:02}  {}", idx + 1, item.title);
                                    egui::CollapsingHeader::new(
                                        RichText::new(title)
                                            .size(13.5)
                                            .strong()
                                            .color(TEXT_PRIMARY),
                                    )
                                    .id_salt(idx)
                                    .default_open(idx == 0)
                                    .show(ui, |ui| {
                                        ui.add_space(6.0);
                                        ui.label(
                                            RichText::new(item.body)
                                                .size(12.8)
                                                .color(Color32::from_rgb(200, 207, 228)),
                                        );

                                        if let Some(cmd) = item.copyable_cmd {
                                            ui.add_space(10.0);
                                            egui::Frame::none()
                                                .fill(BG_DEEP)
                                                .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                                                .rounding(Rounding::same(8.0))
                                                .inner_margin(Margin::same(10.0))
                                                .show(ui, |ui| {
                                                    ui.set_width(ui.available_width());
                                                    ui.label(
                                                        RichText::new(cmd)
                                                            .monospace()
                                                            .size(11.8)
                                                            .color(Color32::from_rgb(165, 243, 252)),
                                                    );
                                                });
                                            ui.add_space(8.0);
                                            let copied_recently = self
                                                .copied_notice
                                                .map(|t| t.elapsed() < Duration::from_secs(2))
                                                .unwrap_or(false);
                                            let btn_text = if copied_recently {
                                                "Скопировано в буфер!"
                                            } else {
                                                "Скопировать команды"
                                            };
                                            let copy_btn = egui::Button::new(
                                                RichText::new(btn_text)
                                                    .size(12.5)
                                                    .strong()
                                                    .color(Color32::WHITE),
                                            )
                                            .fill(if copied_recently {
                                                ACCENT_GREEN
                                            } else {
                                                ACCENT_INDIGO
                                            })
                                            .rounding(Rounding::same(7.0))
                                            .min_size(Vec2::new(160.0, 28.0));

                                            if ui.add(copy_btn).clicked() {
                                                ui.ctx().copy_text(cmd.to_string());
                                                self.copied_notice = Some(Instant::now());
                                            }
                                        }
                                    });
                                });
                            ui.add_space(8.0);
                        }
                        ui.add_space(12.0);
                    });
            });
    }

    fn render_authors_tab(&self, ui: &mut egui::Ui) {
        let card_width = 404.0;

        ui.vertical_centered(|ui| {
            let extra_space = ((ui.available_height() - 480.0) * 0.3).max(20.0);
            ui.add_space(extra_space);

            let (emblem_rect, _) = ui.allocate_exact_size(Vec2::splat(72.0), Sense::hover());
            let painter = ui.painter();
            painter.rect_filled(
                emblem_rect.expand(8.0),
                Rounding::same(24.0),
                with_alpha(ACCENT_INDIGO, 26),
            );
            paint_brand_emblem(painter, emblem_rect, ACCENT_INDIGO);

            ui.add_space(10.0);
            ui.label(
                RichText::new("PopitusZapret")
                    .size(23.0)
                    .strong()
                    .color(TEXT_PRIMARY),
            );
            ui.add_space(2.0);
            ui.label(
                RichText::new("Лёгкий обход для YouTube + Pro-прокси для ChatGPT")
                    .size(12.5)
                    .color(TEXT_SECONDARY),
            );

            ui.add_space(20.0);

            egui::Frame::none()
                .fill(with_alpha(ACCENT_INDIGO, 20))
                .stroke(Stroke::new(1.0_f32, with_alpha(ACCENT_INDIGO, 90)))
                .rounding(Rounding::same(14.0))
                .inner_margin(Margin::symmetric(18.0, 14.0))
                .show(ui, |ui| {
                    ui.set_min_width(card_width - 36.0);
                    ui.set_max_width(card_width - 36.0);
                    ui.with_layout(egui::Layout::top_down(egui::Align::LEFT), |ui| {
                        ui.label(
                            RichText::new("АВТОР POPITUSZAPRET")
                                .size(10.5)
                                .strong()
                                .color(ACCENT_INDIGO_BRIGHT),
                        );
                        ui.add_space(3.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            ui.label(
                                RichText::new("Pop it")
                                    .size(20.0)
                                    .strong()
                                    .color(TEXT_PRIMARY),
                            );
                            ui.hyperlink_to(
                                RichText::new("(Telegram: @Pop_it016)")
                                    .size(14.0)
                                    .strong()
                                    .color(ACCENT_INDIGO_BRIGHT),
                                "https://t.me/Pop_it016",
                            );
                        });
                        ui.add_space(2.0);
                        ui.label(
                            RichText::new("Интерфейс, автоподбор стратегий, прокси и сборка")
                                .size(12.0)
                                .color(TEXT_SECONDARY),
                        );
                    });
                });

            ui.add_space(12.0);

            egui::Frame::none()
                .fill(BG_CARD)
                .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
                .rounding(Rounding::same(14.0))
                .inner_margin(Margin::symmetric(18.0, 16.0))
                .show(ui, |ui| {
                    ui.set_min_width(card_width - 36.0);
                    ui.set_max_width(card_width - 36.0);
                    ui.with_layout(egui::Layout::top_down(egui::Align::LEFT), |ui| {
                        ui.label(
                            RichText::new("ОБХОД СДЕЛАН НА ОСНОВЕ РЕПОЗИТОРИЯ")
                                .size(10.5)
                                .strong()
                                .color(TEXT_MUTED),
                        );
                        ui.add_space(4.0);
                        ui.hyperlink_to(
                            RichText::new("Flowseal / zapret-discord-youtube")
                                .size(15.0)
                                .strong(),
                            "https://github.com/Flowseal/zapret-discord-youtube",
                        );
                        ui.label(
                            RichText::new("Готовые стратегии обхода, списки доменов и конфигурация")
                                .size(12.0)
                                .color(TEXT_SECONDARY),
                        );

                        ui.add_space(12.0);
                        ui.separator();
                        ui.add_space(12.0);

                        ui.label(
                            RichText::new("ДВИЖОК ОБХОДА DPI (WINWS2)")
                                .size(10.5)
                                .strong()
                                .color(TEXT_MUTED),
                        );
                        ui.add_space(4.0);
                        ui.hyperlink_to(
                            RichText::new("bol-van / zapret2").size(15.0).strong(),
                            "https://github.com/bol-van/zapret2",
                        );
                        ui.label(
                            RichText::new("Оригинальный движок обхода DPI и WinDivert-интеграция")
                                .size(12.0)
                                .color(TEXT_SECONDARY),
                        );
                    });
                });

            ui.add_space(18.0);
            ui.label(
                RichText::new("Версия 1.1.0  •  Лицензия MIT  •  Сделано на Rust")
                    .size(11.5)
                    .color(TEXT_MUTED),
            );
        });
    }
}

fn render_metric_tile(ui: &mut egui::Ui, label: &str, value: &str, value_color: Color32) {
    egui::Frame::none()
        .fill(BG_CARD)
        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
        .rounding(Rounding::same(11.0))
        .inner_margin(Margin::symmetric(10.0, 9.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.vertical_centered(|ui| {
                ui.label(RichText::new(label).size(11.0).color(TEXT_MUTED));
                ui.add_space(2.0);
                ui.label(RichText::new(value).size(13.5).strong().color(value_color));
            });
        });
}

fn paint_brand_emblem(painter: &egui::Painter, rect: Rect, accent: Color32) {
    let c = rect.center();
    let r = rect.width().min(rect.height()) * 0.48;

    painter.rect_filled(rect, Rounding::same(r * 0.55), accent);
    painter.rect_stroke(
        rect,
        Rounding::same(r * 0.55),
        Stroke::new(1.0_f32, with_alpha(Color32::WHITE, 70)),
    );

    let top_tri = vec![
        Pos2::new(c.x + r * 0.14, c.y - r * 0.54),
        Pos2::new(c.x - r * 0.36, c.y + r * 0.08),
        Pos2::new(c.x + r * 0.06, c.y + r * 0.08),
    ];
    let bot_tri = vec![
        Pos2::new(c.x - r * 0.14, c.y + r * 0.54),
        Pos2::new(c.x + r * 0.36, c.y - r * 0.08),
        Pos2::new(c.x - r * 0.06, c.y - r * 0.08),
    ];
    painter.add(egui::Shape::convex_polygon(
        top_tri,
        Color32::WHITE,
        Stroke::NONE,
    ));
    painter.add(egui::Shape::convex_polygon(
        bot_tri,
        Color32::WHITE,
        Stroke::NONE,
    ));
}

fn paint_power_icon(painter: &egui::Painter, center: Pos2, radius: f32, color: Color32) {
    let stroke = Stroke::new(3.4_f32, color);

    let segments = 32;
    let start_angle = -std::f32::consts::FRAC_PI_2 + 0.58;
    let end_angle = start_angle + TAU - 1.16;
    let mut pts = Vec::with_capacity(segments + 1);
    for i in 0..=segments {
        let t = i as f32 / segments as f32;
        let a = start_angle + t * (end_angle - start_angle);
        pts.push(Pos2::new(
            center.x + radius * a.cos(),
            center.y + radius * a.sin(),
        ));
    }
    painter.add(egui::Shape::line(pts, stroke));

    painter.line_segment(
        [
            Pos2::new(center.x, center.y - radius - 3.0),
            Pos2::new(center.x, center.y - 2.0),
        ],
        stroke,
    );
}

fn paint_smooth_ring(painter: &egui::Painter, center: Pos2, radius: f32, stroke: Stroke) {
    let segments = 96;
    let mut pts = Vec::with_capacity(segments);
    for i in 0..segments {
        let a = (i as f32 / segments as f32) * TAU;
        pts.push(Pos2::new(
            center.x + radius * a.cos(),
            center.y + radius * a.sin(),
        ));
    }
    painter.add(egui::Shape::closed_line(pts, stroke));
}

fn paint_arc(
    painter: &egui::Painter,
    center: Pos2,
    radius: f32,
    start_angle: f32,
    end_angle: f32,
    stroke: Stroke,
) {
    let segments = 48;
    let mut pts = Vec::with_capacity(segments + 1);
    for i in 0..=segments {
        let t = i as f32 / segments as f32;
        let a = start_angle + t * (end_angle - start_angle);
        pts.push(Pos2::new(
            center.x + radius * a.cos(),
            center.y + radius * a.sin(),
        ));
    }
    painter.add(egui::Shape::line(pts, stroke));
}

fn with_alpha(c: Color32, a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), a)
}

fn blend(a: Color32, b: Color32, t: f32) -> Color32 {
    let lerp = |x: u8, y: u8| -> u8 { (x as f32 + (y as f32 - x as f32) * t).round() as u8 };
    Color32::from_rgb(lerp(a.r(), b.r()), lerp(a.g(), b.g()), lerp(a.b(), b.b()))
}

impl Drop for PopitusApp {
    fn drop(&mut self) {
        self.stop_all();
    }
}

impl eframe::App for PopitusApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        egui::TopBottomPanel::top("top_nav")
            .frame(
                egui::Frame::none()
                    .fill(BG_HEADER)
                    .stroke(Stroke::new(1.0_f32, with_alpha(BORDER_SUBTLE, 140)))
                    .inner_margin(Margin::symmetric(0.0, 2.0)),
            )
            .show(ctx, |ui| {
                self.render_top_nav(ui);
            });

        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(BG_DEEP))
            .show(ctx, |ui| match self.active_tab {
                Tab::Main => self.render_main_tab(ui, ctx),
                Tab::Faq => self.render_faq_tab(ui),
                Tab::Authors => self.render_authors_tab(ui),
            });
    }
}

fn configure_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = BG_DEEP;
    visuals.window_fill = BG_CARD;
    visuals.hyperlink_color = ACCENT_INDIGO_BRIGHT;
    visuals.widgets.noninteractive.fg_stroke.color = TEXT_PRIMARY;
    visuals.widgets.inactive.bg_fill = BG_CARD_ALT;
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(40, 46, 70);
    visuals.selection.bg_fill = with_alpha(ACCENT_INDIGO, 120);
    ctx.set_visuals(visuals);
}

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([452.0, 660.0])
            .with_min_inner_size([420.0, 600.0])
            .with_title("PopitusZapret"),
        ..Default::default()
    };

    eframe::run_native(
        "PopitusZapret",
        options,
        Box::new(|cc| Ok(Box::new(PopitusApp::new(cc)))),
    )
}

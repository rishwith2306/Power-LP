use crate::hardware::{
    apply_via_pkexec, ideapad_fan_mode_label, legion_powermode_label, probe_capabilities,
    read_battery_telemetry, read_current_settings, BatteryTelemetry, FanReading,
    HardwareCapabilities, HwmonFanSetting, PowerSettings, UsbPeripheralKind,
};
use eframe::egui;
use egui::{Color32, RichText, Stroke, Ui};
use egui_plot::{Line, Plot, PlotPoints};
use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

const MAX_HISTORY_SECS: usize = 60;

const BG_DARK: Color32 = Color32::from_rgb(17, 20, 27);
const CARD_BG: Color32 = Color32::from_rgb(26, 31, 42);
const CARD_BORDER: Color32 = Color32::from_rgb(44, 52, 70);
const ACCENT_CYAN: Color32 = Color32::from_rgb(56, 189, 248);
const ACCENT_GREEN: Color32 = Color32::from_rgb(52, 211, 153);
const ACCENT_AMBER: Color32 = Color32::from_rgb(251, 191, 36);
const ACCENT_RED: Color32 = Color32::from_rgb(248, 113, 113);
const TEXT_MUTED: Color32 = Color32::from_rgb(148, 163, 184);

#[derive(Debug, Default)]
struct TelemetryState {
    latest: BatteryTelemetry,
    watt_history: VecDeque<f64>,
}

#[derive(Debug, Clone)]
enum ApplyStatus {
    Idle,
    Applying,
    Success(String),
    Error(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ControlTab {
    All,
    CpuThermal,
    GpuDisplay,
    RadiosPci,
    PeripheralsKernel,
}

impl ControlTab {
    fn label(self) -> &'static str {
        match self {
            ControlTab::All => "All Controls",
            ControlTab::CpuThermal => "CPU & Thermal",
            ControlTab::GpuDisplay => "GPU & Display",
            ControlTab::RadiosPci => "Radios & PCI",
            ControlTab::PeripheralsKernel => "Peripherals & Kernel",
        }
    }
}

pub struct PowerLpApp {
    caps: HardwareCapabilities,
    settings: PowerSettings,
    telemetry: Arc<Mutex<TelemetryState>>,
    apply_status: Arc<Mutex<ApplyStatus>>,
    needs_sync: Arc<AtomicBool>,
    active_tab: ControlTab,
}

impl PowerLpApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        configure_style(&cc.egui_ctx);

        let caps = probe_capabilities();
        let settings = read_current_settings(&caps);
        let initial_bat = read_battery_telemetry();

        let mut initial_history = VecDeque::with_capacity(MAX_HISTORY_SECS);
        if initial_bat.present {
            initial_history.push_back(initial_bat.watts);
        }

        let telemetry = Arc::new(Mutex::new(TelemetryState {
            latest: initial_bat,
            watt_history: initial_history,
        }));

        // Background 1-second telemetry polling thread
        let telemetry_bg = Arc::clone(&telemetry);
        let ctx = cc.egui_ctx.clone();
        thread::spawn(move || loop {
            thread::sleep(Duration::from_secs(1));
            let sample = read_battery_telemetry();
            if let Ok(mut guard) = telemetry_bg.lock() {
                if sample.present {
                    if guard.watt_history.len() >= MAX_HISTORY_SECS {
                        guard.watt_history.pop_front();
                    }
                    guard.watt_history.push_back(sample.watts);
                }
                guard.latest = sample;
            }
            ctx.request_repaint();
        });

        Self {
            caps,
            settings,
            telemetry,
            apply_status: Arc::new(Mutex::new(ApplyStatus::Idle)),
            needs_sync: Arc::new(AtomicBool::new(false)),
            active_tab: ControlTab::All,
        }
    }

    fn dispatch_apply(&self, patch: PowerSettings, ctx: &egui::Context) {
        let status_arc = Arc::clone(&self.apply_status);
        let sync_flag = Arc::clone(&self.needs_sync);
        if let Ok(mut s) = status_arc.lock() {
            *s = ApplyStatus::Applying;
        }
        let ctx_clone = ctx.clone();
        thread::spawn(move || {
            let res = apply_via_pkexec(&patch);
            if let Ok(mut s) = status_arc.lock() {
                *s = match res {
                    Ok(msg) => ApplyStatus::Success(msg),
                    Err(err) => ApplyStatus::Error(err),
                };
            }
            sync_flag.store(true, Ordering::SeqCst);
            ctx_clone.request_repaint();
        });
    }

    fn render_header(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("⚡ Power-LP")
                    .size(20.0)
                    .strong()
                    .color(Color32::WHITE),
            );
            ui.label(
                RichText::new("Linux Kernel Power & Kill-Switch Console")
                    .size(12.5)
                    .color(TEXT_MUTED),
            );

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .button("↻ Refresh Live")
                    .on_hover_text("Re-probe /sys and read current kernel values")
                    .clicked()
                {
                    self.caps = probe_capabilities();
                    self.settings = read_current_settings(&self.caps);
                    if let Ok(mut s) = self.apply_status.lock() {
                        *s = ApplyStatus::Success("Refreshed live hardware state.".to_string());
                    }
                }

                let badge = format!("{} controls detected", self.caps.detected_control_count());
                egui::Frame::none()
                    .fill(Color32::from_rgb(30, 41, 59))
                    .rounding(egui::Rounding::same(6.0))
                    .inner_margin(egui::Margin::symmetric(8.0, 4.0))
                    .show(ui, |ui| {
                        ui.label(RichText::new(badge).size(11.5).color(ACCENT_CYAN));
                    });
            });
        });
    }

    fn render_telemetry_dashboard(&self, ui: &mut Ui) {
        let (latest, history): (BatteryTelemetry, Vec<f64>) = {
            let guard = self.telemetry.lock().unwrap();
            (
                guard.latest.clone(),
                guard.watt_history.iter().copied().collect(),
            )
        };

        let (avg_w, min_w, max_w) = if history.is_empty() {
            (0.0, 0.0, 0.0)
        } else {
            let sum: f64 = history.iter().sum();
            let min = history.iter().copied().fold(f64::INFINITY, f64::min);
            let max = history.iter().copied().fold(0.0_f64, f64::max);
            (sum / history.len() as f64, min, max)
        };

        card_frame(ui, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.set_min_width(245.0);
                    ui.label(
                        RichText::new("LIVE POWER TELEMETRY")
                            .size(11.0)
                            .strong()
                            .color(TEXT_MUTED),
                    );

                    if latest.present {
                        let watt_color = if latest.watts < 10.0 {
                            ACCENT_GREEN
                        } else if latest.watts < 20.0 {
                            ACCENT_AMBER
                        } else {
                            ACCENT_RED
                        };

                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(format!("{:.2} W", latest.watts))
                                    .size(32.0)
                                    .strong()
                                    .color(watt_color),
                            );
                            if let Some(mins) = latest.time_remaining_mins {
                                let hrs = mins / 60;
                                let rem = mins % 60;
                                ui.label(
                                    RichText::new(format!("~{}h {:02}m left", hrs, rem))
                                        .size(13.0)
                                        .color(ACCENT_CYAN),
                                );
                            }
                        });

                        ui.label(
                            RichText::new(format!(
                                "{} ({:.0}%)  •  {:.2} V",
                                latest.status, latest.capacity_pct, latest.voltage_v
                            ))
                            .size(13.0)
                            .color(Color32::from_rgb(226, 232, 240)),
                        );

                        if !history.is_empty() {
                            ui.label(
                                RichText::new(format!(
                                    "60s Avg: {:.1}W  |  Min: {:.1}W  |  Peak: {:.1}W",
                                    avg_w, min_w, max_w
                                ))
                                .size(11.5)
                                .color(TEXT_MUTED),
                            );
                        }

                        let mut meta = vec![latest.name.clone()];
                        if let Some(temp) = latest.cpu_temp_c {
                            meta.push(format!("CPU {:.0}°C", temp));
                        }
                        if let Some(cycles) = latest.cycle_count {
                            meta.push(format!("{} cycles", cycles));
                        }
                        if let Some(health) = latest.health_pct {
                            meta.push(format!("Health {:.1}%", health));
                        }
                        ui.label(
                            RichText::new(meta.join("  •  "))
                                .size(11.5)
                                .color(TEXT_MUTED),
                        );
                        if !latest.fans.is_empty() {
                            let fan_summary: Vec<String> = latest
                                .fans
                                .iter()
                                .map(|f| format!("{}: {} RPM", f.label, f.rpm))
                                .collect();
                            ui.label(
                                RichText::new(fan_summary.join("  •  "))
                                    .size(11.5)
                                    .color(ACCENT_CYAN),
                            );
                        }
                    } else {
                        ui.label(
                            RichText::new("AC / Desktop Power")
                                .size(22.0)
                                .strong()
                                .color(TEXT_MUTED),
                        );
                        if let Some(temp) = latest.cpu_temp_c {
                            ui.label(
                                RichText::new(format!("CPU Package Temp: {:.1}°C", temp))
                                    .size(13.0)
                                    .color(ACCENT_CYAN),
                            );
                        }
                        if !latest.fans.is_empty() {
                            let fan_summary: Vec<String> = latest
                                .fans
                                .iter()
                                .map(|f| format!("{}: {} RPM", f.label, f.rpm))
                                .collect();
                            ui.label(
                                RichText::new(fan_summary.join("  •  "))
                                    .size(12.0)
                                    .color(ACCENT_CYAN),
                            );
                        }
                        ui.label(
                            RichText::new("No /sys/class/power_supply/BAT* detected.")
                                .size(12.0)
                                .color(TEXT_MUTED),
                        );
                    }
                });

                ui.add_space(12.0);

                // Rolling 60-second wattage graph
                let points: PlotPoints = history
                    .iter()
                    .enumerate()
                    .map(|(i, &w)| {
                        let x = -((history.len().saturating_sub(1) - i) as f64);
                        [x, w]
                    })
                    .collect();

                let line = Line::new(points)
                    .name("Power Draw (W)")
                    .color(ACCENT_CYAN)
                    .width(2.0_f32)
                    .fill(0.0_f32);

                Plot::new("wattage_plot")
                    .height(125.0)
                    .include_x(-60.0)
                    .include_x(0.0)
                    .include_y(0.0)
                    .show_axes([true, true])
                    .allow_drag(false)
                    .allow_zoom(false)
                    .allow_scroll(false)
                    .x_axis_label("Seconds Ago")
                    .y_axis_label("Watts")
                    .show(ui, |plot_ui| {
                        plot_ui.line(line);
                    });
            });
        });
    }

    fn render_presets_and_tabs(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        card_frame(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                let extreme_btn = egui::Button::new(
                    RichText::new("⚡ Extreme Survival Mode")
                        .strong()
                        .color(Color32::WHITE),
                )
                .fill(Color32::from_rgb(16, 130, 82))
                .min_size(egui::vec2(185.0, 32.0));

                if ui.add(extreme_btn).clicked() {
                    let preset = PowerSettings::extreme_survival(&self.caps);
                    merge_settings(&mut self.settings, &preset);
                    self.dispatch_apply(preset, ctx);
                }

                let balanced_btn = egui::Button::new(
                    RichText::new("⚖ Restore Balanced")
                        .strong()
                        .color(Color32::WHITE),
                )
                .fill(Color32::from_rgb(51, 65, 85))
                .min_size(egui::vec2(150.0, 32.0));

                if ui.add(balanced_btn).clicked() {
                    let preset = PowerSettings::balanced(&self.caps);
                    merge_settings(&mut self.settings, &preset);
                    self.dispatch_apply(preset, ctx);
                }

                let perf_btn = egui::Button::new(
                    RichText::new("🚀 AC Performance")
                        .strong()
                        .color(Color32::WHITE),
                )
                .fill(Color32::from_rgb(180, 83, 9))
                .min_size(egui::vec2(145.0, 32.0));

                if ui.add(perf_btn).clicked() {
                    let preset = PowerSettings::performance(&self.caps);
                    merge_settings(&mut self.settings, &preset);
                    self.dispatch_apply(preset, ctx);
                }
            });

            if self.caps.conservation_mode_path.is_some()
                || self.caps.charge_threshold_path.is_some()
                || self.caps.platform_profile_path.is_some()
            {
                ui.add_space(4.0);
                ui.separator();
                ui.add_space(4.0);
            }

            ui.horizontal_wrapped(|ui| {
                if self.caps.conservation_mode_path.is_some() {
                    let mut val = self.settings.conservation_mode.unwrap_or(false);
                    if ui
                        .checkbox(&mut val, "Lenovo Conservation Mode (~60% cap)")
                        .changed()
                    {
                        self.settings.conservation_mode = Some(val);
                        self.dispatch_apply(
                            PowerSettings {
                                conservation_mode: Some(val),
                                ..Default::default()
                            },
                            ctx,
                        );
                    }
                } else if self.caps.charge_threshold_path.is_some() {
                    let mut pct = self.settings.charge_end_threshold.unwrap_or(100);
                    ui.label("Charge Cap:");
                    let resp = ui.add(egui::Slider::new(&mut pct, 50..=100).suffix("%"));
                    self.settings.charge_end_threshold = Some(pct);
                    if resp.drag_stopped() || (resp.changed() && !resp.dragged()) {
                        self.dispatch_apply(
                            PowerSettings {
                                charge_end_threshold: Some(pct),
                                ..Default::default()
                            },
                            ctx,
                        );
                    }
                }

                if self.caps.platform_profile_path.is_some()
                    && !self.caps.platform_profile_choices.is_empty()
                {
                    let current = self
                        .settings
                        .platform_profile
                        .clone()
                        .unwrap_or_else(|| self.caps.platform_profile_choices[0].clone());
                    ui.label("ACPI Platform Profile:");
                    egui::ComboBox::from_id_salt("platform_profile_combo")
                        .selected_text(&current)
                        .show_ui(ui, |ui| {
                            for choice in &self.caps.platform_profile_choices {
                                if ui.selectable_label(*choice == current, choice).clicked() {
                                    self.settings.platform_profile = Some(choice.clone());
                                    self.dispatch_apply(
                                        PowerSettings {
                                            platform_profile: Some(choice.clone()),
                                            ..Default::default()
                                        },
                                        ctx,
                                    );
                                }
                            }
                        });
                    if self.caps.power_profiles_daemon_active
                        && self
                            .caps
                            .platform_profile_choices
                            .iter()
                            .any(|c| c == "max-power" || c == "custom")
                    {
                        ui.label(
                            RichText::new("(PPD active: max-power/custom may revert)")
                                .size(11.0)
                                .color(ACCENT_AMBER),
                        )
                        .on_hover_text(
                            "power-profiles-daemon only supports low-power, balanced, and performance.",
                        );
                    }
                }
            });
        });

        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            for tab in [
                ControlTab::All,
                ControlTab::CpuThermal,
                ControlTab::GpuDisplay,
                ControlTab::RadiosPci,
                ControlTab::PeripheralsKernel,
            ] {
                let selected = self.active_tab == tab;
                let btn = egui::Button::new(
                    RichText::new(tab.label())
                        .size(12.5)
                        .color(if selected { Color32::WHITE } else { TEXT_MUTED }),
                )
                .fill(if selected {
                    Color32::from_rgb(37, 99, 235)
                } else {
                    CARD_BG
                })
                .rounding(egui::Rounding::same(6.0));
                if ui.add(btn).clicked() {
                    self.active_tab = tab;
                }
            }
        });
    }

    fn render_cpu_card(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let has_any = self.caps.turbo_path.is_some()
            || self.caps.smt_control_path.is_some()
            || !self.caps.cpu_online_paths.is_empty()
            || !self.caps.cpu_governors.is_empty()
            || !self.caps.cpu_epp_options.is_empty()
            || self.caps.cpu_freq_range_khz.is_some()
            || self.caps.rapl_limit_path.is_some();

        if !has_any {
            return;
        }

        card_frame(ui, |ui| {
            card_title(ui, "CPU, Cores & Package Wattage");

            ui.horizontal_wrapped(|ui| {
                if self.caps.turbo_path.is_some() {
                    let mut turbo = self.settings.turbo_boost.unwrap_or(true);
                    if ui.checkbox(&mut turbo, "CPU Turbo Boost").changed() {
                        self.settings.turbo_boost = Some(turbo);
                        self.dispatch_apply(
                            PowerSettings {
                                turbo_boost: Some(turbo),
                                ..Default::default()
                            },
                            ctx,
                        );
                    }
                }

                if self.caps.smt_control_path.is_some() {
                    let mut smt = self.settings.smt_enabled.unwrap_or(true);
                    if ui
                        .checkbox(&mut smt, "SMT / Hyper-Threading")
                        .on_hover_text("Disable SMT threads via /sys/devices/system/cpu/smt/control")
                        .changed()
                    {
                        self.settings.smt_enabled = Some(smt);
                        self.dispatch_apply(
                            PowerSettings {
                                smt_enabled: Some(smt),
                                ..Default::default()
                            },
                            ctx,
                        );
                    }
                }
            });

            if !self.caps.cpu_online_paths.is_empty() {
                let total = 1 + self.caps.cpu_online_paths.len();
                let mut active = self.settings.active_cpu_cores.unwrap_or(total).clamp(1, total);
                ui.horizontal(|ui| {
                    ui.label("Active CPU Cores:");
                    let resp = ui.add(
                        egui::Slider::new(&mut active, 1..=total)
                            .suffix(format!(" / {}", total)),
                    );
                    self.settings.active_cpu_cores = Some(active);
                    if resp.drag_stopped() || (resp.changed() && !resp.dragged()) {
                        self.dispatch_apply(
                            PowerSettings {
                                active_cpu_cores: Some(active),
                                ..Default::default()
                            },
                            ctx,
                        );
                    }
                });
            }

            if !self.caps.cpu_governors.is_empty() {
                let current = self
                    .settings
                    .cpu_governor
                    .clone()
                    .unwrap_or_else(|| self.caps.cpu_governors[0].clone());
                ui.horizontal(|ui| {
                    ui.label("CPU Governor:");
                    egui::ComboBox::from_id_salt("cpu_gov_combo")
                        .selected_text(&current)
                        .show_ui(ui, |ui| {
                            for gov in &self.caps.cpu_governors {
                                if ui.selectable_label(*gov == current, gov).clicked() {
                                    self.settings.cpu_governor = Some(gov.clone());
                                    self.dispatch_apply(
                                        PowerSettings {
                                            cpu_governor: Some(gov.clone()),
                                            ..Default::default()
                                        },
                                        ctx,
                                    );
                                }
                            }
                        });
                });
            }

            if !self.caps.cpu_epp_options.is_empty() {
                let current = self
                    .settings
                    .cpu_epp
                    .clone()
                    .unwrap_or_else(|| self.caps.cpu_epp_options[0].clone());
                ui.horizontal(|ui| {
                    ui.label("Energy Perf Preference (EPP):");
                    egui::ComboBox::from_id_salt("cpu_epp_combo")
                        .selected_text(&current)
                        .show_ui(ui, |ui| {
                            for epp in &self.caps.cpu_epp_options {
                                if ui.selectable_label(*epp == current, epp).clicked() {
                                    self.settings.cpu_epp = Some(epp.clone());
                                    self.dispatch_apply(
                                        PowerSettings {
                                            cpu_epp: Some(epp.clone()),
                                            ..Default::default()
                                        },
                                        ctx,
                                    );
                                }
                            }
                        });
                });
            }

            if let Some((min_khz, max_khz)) = self.caps.cpu_freq_range_khz {
                let min_ghz = min_khz as f64 / 1_000_000.0;
                let max_ghz = max_khz as f64 / 1_000_000.0;
                let mut cur_ghz = self
                    .settings
                    .max_cpu_freq_khz
                    .unwrap_or(max_khz) as f64
                    / 1_000_000.0;

                ui.horizontal(|ui| {
                    ui.label("Max CPU Frequency:");
                    let resp = ui.add(
                        egui::Slider::new(&mut cur_ghz, min_ghz..=max_ghz)
                            .step_by(0.1)
                            .suffix(" GHz"),
                    );
                    let new_khz = (cur_ghz * 1_000_000.0).round() as u64;
                    self.settings.max_cpu_freq_khz = Some(new_khz);
                    if resp.drag_stopped() || (resp.changed() && !resp.dragged()) {
                        self.dispatch_apply(
                            PowerSettings {
                                max_cpu_freq_khz: Some(new_khz),
                                ..Default::default()
                            },
                            ctx,
                        );
                    }
                });
            }

            if self.caps.rapl_limit_path.is_some() {
                let max_w = self
                    .caps
                    .rapl_max_uw
                    .map(|uw| (uw as f64 / 1_000_000.0).clamp(15.0, 200.0))
                    .unwrap_or(55.0);
                let mut watts = self
                    .settings
                    .rapl_limit_watts
                    .unwrap_or(15.0)
                    .clamp(5.0, max_w);

                ui.horizontal(|ui| {
                    ui.label("RAPL Package Power Cap:");
                    let resp = ui.add(
                        egui::Slider::new(&mut watts, 5.0..=max_w)
                            .step_by(0.5)
                            .suffix(" W"),
                    );
                    self.settings.rapl_limit_watts = Some(watts);
                    if resp.drag_stopped() || (resp.changed() && !resp.dragged()) {
                        self.dispatch_apply(
                            PowerSettings {
                                rapl_limit_watts: Some(watts),
                                ..Default::default()
                            },
                            ctx,
                        );
                    }
                });
            }
        });
    }

    fn render_fan_card(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let live_fans: Vec<FanReading> = self
            .telemetry
            .lock()
            .map(|g| g.latest.fans.clone())
            .unwrap_or_default();

        let has_any = self.caps.legion.is_some()
            || self.caps.ideapad_fan_mode_path.is_some()
            || !self.caps.hwmon_fans.is_empty()
            || !self.caps.acpi_fans.is_empty()
            || !live_fans.is_empty();

        if !has_any {
            return;
        }

        card_frame(ui, |ui| {
            card_title(ui, "Fan Speed & Thermal Cooling");

            if !live_fans.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Live RPM:").strong().color(TEXT_MUTED));
                    for fan in &live_fans {
                        let rpm_color = if fan.rpm == 0 {
                            TEXT_MUTED
                        } else if fan.rpm < 3000 {
                            ACCENT_GREEN
                        } else if fan.rpm < 4500 {
                            ACCENT_AMBER
                        } else {
                            ACCENT_RED
                        };
                        ui.label(
                            RichText::new(format!("{}: {} RPM", fan.label, fan.rpm))
                                .color(rpm_color),
                        );
                    }
                });
                ui.add_space(4.0);
            } else {
                ui.label(
                    RichText::new(
                        "No hwmon fan RPM tachometer exposed by current kernel drivers.",
                    )
                    .size(11.5)
                    .color(TEXT_MUTED),
                );
                ui.add_space(4.0);
            }

            if let Some(legion) = self.caps.legion.clone() {
                if legion.fan_fullspeed_path.is_some() {
                    let mut fullspeed = self.settings.legion_fan_fullspeed.unwrap_or(false);
                    ui.horizontal_wrapped(|ui| {
                        let toggle_label = if fullspeed {
                            "🔥 Max Fan Speed: ON (Full RPM)"
                        } else {
                            "🚀 Enable Max Fan Speed (Full RPM)"
                        };
                        let btn = egui::Button::new(
                            RichText::new(toggle_label)
                                .strong()
                                .color(Color32::WHITE),
                        )
                        .fill(if fullspeed {
                            Color32::from_rgb(220, 38, 38)
                        } else {
                            Color32::from_rgb(37, 99, 235)
                        })
                        .rounding(egui::Rounding::same(6.0));

                        if ui
                            .add(btn)
                            .on_hover_text(
                                "Toggles /sys/devices/platform/legion/fan_fullspeed (automatically switches Legion powermode to Custom 255)",
                            )
                            .clicked()
                        {
                            fullspeed = !fullspeed;
                            self.settings.legion_fan_fullspeed = Some(fullspeed);
                            if fullspeed {
                                self.settings.legion_powermode = Some(255);
                            }
                            self.dispatch_apply(
                                PowerSettings {
                                    legion_fan_fullspeed: Some(fullspeed),
                                    legion_powermode: if fullspeed { None } else { Some(3) },
                                    ..Default::default()
                                },
                                ctx,
                            );
                        }

                        if fullspeed {
                            ui.label(
                                RichText::new("Custom mode (255) active — fans ramping to max")
                                    .size(11.5)
                                    .color(ACCENT_AMBER),
                            );
                        }
                    });
                    ui.add_space(4.0);
                }

                let current_pm = self.settings.legion_powermode;
                ui.horizontal_wrapped(|ui| {
                    ui.label("Legion / LOQ Thermal Mode:");
                    for (mode, label) in [
                        (1u8, "Quiet (1)"),
                        (2u8, "Balanced (2)"),
                        (3u8, "Performance (3)"),
                        (224u8, "Max Power (224)"),
                        (255u8, "Custom (255)"),
                    ] {
                        let selected = current_pm == Some(mode);
                        let btn = egui::Button::new(
                            RichText::new(label)
                                .size(12.0)
                                .color(if selected { Color32::WHITE } else { TEXT_MUTED }),
                        )
                        .fill(if selected {
                            if mode == 224 {
                                Color32::from_rgb(180, 83, 9)
                            } else {
                                Color32::from_rgb(37, 99, 235)
                            }
                        } else {
                            Color32::from_rgb(35, 42, 56)
                        })
                        .rounding(egui::Rounding::same(5.0));

                        if ui
                            .add(btn)
                            .on_hover_text(format!(
                                "Set /sys/devices/platform/legion/powermode={} ({})",
                                mode,
                                legion_powermode_label(mode)
                            ))
                            .clicked()
                        {
                            let disable_fullspeed = if mode != 255 { Some(false) } else { None };
                            self.settings.legion_powermode = Some(mode);
                            if disable_fullspeed == Some(false) {
                                self.settings.legion_fan_fullspeed = Some(false);
                            }
                            self.dispatch_apply(
                                PowerSettings {
                                    legion_powermode: Some(mode),
                                    legion_fan_fullspeed: disable_fullspeed,
                                    ..Default::default()
                                },
                                ctx,
                            );
                        }
                    }
                });
                ui.add_space(4.0);
            }

            if self.caps.ideapad_fan_mode_path.is_some() && self.caps.legion.is_none() {
                let current_mode = self.settings.ideapad_fan_mode;
                ui.horizontal_wrapped(|ui| {
                    let label = if self.caps.lenovo_gamezone_active {
                        "Lenovo EC Fan Mode (Legacy VPC2004):"
                    } else {
                        "Lenovo EC Fan Mode:"
                    };
                    ui.label(label);
                    for (mode, label) in [
                        (0u8, "Super Silent (0)"),
                        (1u8, "Standard (1)"),
                        (4u8, "Performance (4)"),
                        (2u8, "Dust Clean / Max (2)"),
                    ] {
                        let selected = current_mode == Some(mode);
                        let btn = egui::Button::new(
                            RichText::new(label)
                                .size(12.0)
                                .color(if selected { Color32::WHITE } else { TEXT_MUTED }),
                        )
                        .fill(if selected {
                            Color32::from_rgb(37, 99, 235)
                        } else {
                            Color32::from_rgb(35, 42, 56)
                        })
                        .rounding(egui::Rounding::same(5.0));

                        if ui
                            .add(btn)
                            .on_hover_text(format!(
                                "Set ideapad_acpi fan_mode={} ({})",
                                mode,
                                ideapad_fan_mode_label(mode)
                            ))
                            .clicked()
                        {
                            self.settings.ideapad_fan_mode = Some(mode);
                            self.dispatch_apply(
                                PowerSettings {
                                    ideapad_fan_mode: Some(mode),
                                    ..Default::default()
                                },
                                ctx,
                            );
                        }
                    }
                });
            }

            if !self.caps.hwmon_fans.is_empty() {
                ui.add_space(4.0);
                let hwmon_fans = self.caps.hwmon_fans.clone();
                for fan in hwmon_fans {
                    let current_entry = self
                        .settings
                        .hwmon_fans
                        .get(&fan.id)
                        .cloned()
                        .unwrap_or_default();
                    let mut manual = current_entry.manual.unwrap_or(false);
                    let mut pct = current_entry.speed_pct.unwrap_or(50).min(100);

                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(&fan.label).strong());

                        if fan.enable_path.is_some() {
                            if ui
                                .checkbox(&mut manual, "Manual PWM")
                                .on_hover_text("Uncheck to return fan control to automatic BIOS curve (pwm_enable=2)")
                                .changed()
                            {
                                let cfg = HwmonFanSetting {
                                    manual: Some(manual),
                                    speed_pct: if manual { Some(pct) } else { current_entry.speed_pct },
                                };
                                self.settings.hwmon_fans.insert(fan.id.clone(), cfg.clone());
                                let mut map = BTreeMap::new();
                                map.insert(
                                    fan.id.clone(),
                                    HwmonFanSetting {
                                        manual: Some(manual),
                                        speed_pct: if manual { Some(pct) } else { None },
                                    },
                                );
                                self.dispatch_apply(
                                    PowerSettings {
                                        hwmon_fans: map,
                                        ..Default::default()
                                    },
                                    ctx,
                                );
                            }
                        }

                        let resp = ui.add(egui::Slider::new(&mut pct, 0..=100).suffix("%"));
                        let slider_committed = resp.drag_stopped() || (resp.changed() && !resp.dragged());
                        if resp.changed() || slider_committed {
                            let cfg = HwmonFanSetting {
                                manual: if slider_committed { Some(true) } else { Some(manual) },
                                speed_pct: Some(pct),
                            };
                            self.settings.hwmon_fans.insert(fan.id.clone(), cfg);
                        }
                        if slider_committed {
                            let mut map = BTreeMap::new();
                            map.insert(
                                fan.id.clone(),
                                HwmonFanSetting {
                                    manual: Some(true),
                                    speed_pct: Some(pct),
                                },
                            );
                            self.dispatch_apply(
                                PowerSettings {
                                    hwmon_fans: map,
                                    ..Default::default()
                                },
                                ctx,
                            );
                        }

                        for quick_pct in [25u8, 50, 75, 100] {
                            if ui.small_button(format!("{}%", quick_pct)).clicked() {
                                let cfg = HwmonFanSetting {
                                    manual: Some(true),
                                    speed_pct: Some(quick_pct),
                                };
                                self.settings.hwmon_fans.insert(fan.id.clone(), cfg.clone());
                                let mut map = BTreeMap::new();
                                map.insert(fan.id.clone(), cfg);
                                self.dispatch_apply(
                                    PowerSettings {
                                        hwmon_fans: map,
                                        ..Default::default()
                                    },
                                    ctx,
                                );
                            }
                        }

                        if fan.enable_path.is_some() && ui.small_button("Auto").clicked() {
                            self.settings.hwmon_fans.insert(
                                fan.id.clone(),
                                HwmonFanSetting {
                                    manual: Some(false),
                                    speed_pct: Some(pct),
                                },
                            );
                            let mut map = BTreeMap::new();
                            map.insert(
                                fan.id.clone(),
                                HwmonFanSetting {
                                    manual: Some(false),
                                    speed_pct: None,
                                },
                            );
                            self.dispatch_apply(
                                PowerSettings {
                                    hwmon_fans: map,
                                    ..Default::default()
                                },
                                ctx,
                            );
                        }
                    });
                }
            }

            if !self.caps.acpi_fans.is_empty() {
                ui.add_space(4.0);
                let acpi_fans = self.caps.acpi_fans.clone();
                ui.horizontal_wrapped(|ui| {
                    ui.label("ACPI Cooling Fans:");
                    if ui.small_button("All Auto / 0").clicked() {
                        let mut map = BTreeMap::new();
                        for fan in &acpi_fans {
                            self.settings.acpi_fan_states.insert(fan.id.clone(), 0);
                            map.insert(fan.id.clone(), 0);
                        }
                        self.dispatch_apply(
                            PowerSettings {
                                acpi_fan_states: map,
                                ..Default::default()
                            },
                            ctx,
                        );
                    }
                    if ui.small_button("All Max").clicked() {
                        let mut map = BTreeMap::new();
                        for fan in &acpi_fans {
                            self.settings
                                .acpi_fan_states
                                .insert(fan.id.clone(), fan.max_state);
                            map.insert(fan.id.clone(), fan.max_state);
                        }
                        self.dispatch_apply(
                            PowerSettings {
                                acpi_fan_states: map,
                                ..Default::default()
                            },
                            ctx,
                        );
                    }
                });

                ui.horizontal_wrapped(|ui| {
                    for fan in &acpi_fans {
                        let mut state = self
                            .settings
                            .acpi_fan_states
                            .get(&fan.id)
                            .copied()
                            .unwrap_or(0)
                            .min(fan.max_state);

                        if fan.max_state == 1 {
                            let mut on = state == 1;
                            if ui.checkbox(&mut on, &fan.label).changed() {
                                let new_state = if on { 1 } else { 0 };
                                self.settings.acpi_fan_states.insert(fan.id.clone(), new_state);
                                let mut map = BTreeMap::new();
                                map.insert(fan.id.clone(), new_state);
                                self.dispatch_apply(
                                    PowerSettings {
                                        acpi_fan_states: map,
                                        ..Default::default()
                                    },
                                    ctx,
                                );
                            }
                        } else {
                            ui.label(format!("{}:", fan.label));
                            let resp = ui.add(egui::Slider::new(&mut state, 0..=fan.max_state));
                            self.settings.acpi_fan_states.insert(fan.id.clone(), state);
                            if resp.drag_stopped() || (resp.changed() && !resp.dragged()) {
                                let mut map = BTreeMap::new();
                                map.insert(fan.id.clone(), state);
                                self.dispatch_apply(
                                    PowerSettings {
                                        acpi_fan_states: map,
                                        ..Default::default()
                                    },
                                    ctx,
                                );
                            }
                        }
                    }
                });
            }

            if self.caps.legion.is_none()
                && self.caps.hwmon_fans.is_empty()
                && self.caps.lenovo_gamezone_active
            {
                ui.add_space(4.0);
                ui.label(
                    RichText::new(
                        "Note: Direct manual PWM/RPM fan overrides are unavailable under the current kernel (lenovo-wmi-other / legion-laptop driver not loaded). On Lenovo GameZone/LOQ models, VPC2004 fan_mode is often ignored by EC firmware and fan curves follow ACPI Platform Profile under CPU/GPU load.",
                    )
                    .size(11.0)
                    .color(ACCENT_AMBER),
                );
            } else if self.caps.platform_profile_path.is_some() {
                ui.add_space(2.0);
                ui.label(
                    RichText::new(
                        "Tip: ACPI Platform Profile above also adjusts firmware fan curves (e.g. low-power vs performance).",
                    )
                    .size(11.0)
                    .color(TEXT_MUTED),
                );
            }
        });
    }

    fn render_gpu_and_lighting_card(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let has_any = self.caps.intel_gpu_freq.is_some()
            || self.caps.amd_gpu_dpm_path.is_some()
            || !self.caps.gpu_runtime_pm_paths.is_empty()
            || self.caps.backlight.is_some()
            || self.caps.kbd_backlight.is_some();

        if !has_any {
            return;
        }

        card_frame(ui, |ui| {
            card_title(ui, "GPU, Display & Keyboard Lighting");

            if let Some((min_mhz, max_mhz)) = self
                .caps
                .intel_gpu_freq
                .as_ref()
                .map(|g| (g.min_mhz, g.max_mhz))
            {
                let mut cur_mhz = self
                    .settings
                    .intel_gpu_max_mhz
                    .unwrap_or(max_mhz)
                    .clamp(min_mhz, max_mhz);
                ui.horizontal(|ui| {
                    ui.label("Intel GPU Max Freq:");
                    let resp = ui.add(
                        egui::Slider::new(&mut cur_mhz, min_mhz..=max_mhz)
                            .step_by(50.0)
                            .suffix(" MHz"),
                    );
                    self.settings.intel_gpu_max_mhz = Some(cur_mhz);
                    if resp.drag_stopped() || (resp.changed() && !resp.dragged()) {
                        self.dispatch_apply(
                            PowerSettings {
                                intel_gpu_max_mhz: Some(cur_mhz),
                                ..Default::default()
                            },
                            ctx,
                        );
                    }
                });
            }

            if self.caps.amd_gpu_dpm_path.is_some() {
                let current = self
                    .settings
                    .amd_gpu_dpm_level
                    .clone()
                    .unwrap_or_else(|| "auto".to_string());
                ui.horizontal(|ui| {
                    ui.label("AMD GPU DPM Level:");
                    egui::ComboBox::from_id_salt("amd_dpm_combo")
                        .selected_text(&current)
                        .show_ui(ui, |ui| {
                            for lvl in ["low", "auto", "high"] {
                                if ui.selectable_label(current == lvl, lvl).clicked() {
                                    self.settings.amd_gpu_dpm_level = Some(lvl.to_string());
                                    self.dispatch_apply(
                                        PowerSettings {
                                            amd_gpu_dpm_level: Some(lvl.to_string()),
                                            ..Default::default()
                                        },
                                        ctx,
                                    );
                                }
                            }
                        });
                });
            }

            if !self.caps.gpu_runtime_pm_paths.is_empty() {
                let mut gpu_pm = self.settings.gpu_runtime_pm_auto.unwrap_or(true);
                if ui
                    .checkbox(&mut gpu_pm, "GPU Runtime PM = auto (allow D3cold/idle)")
                    .changed()
                {
                    self.settings.gpu_runtime_pm_auto = Some(gpu_pm);
                    self.dispatch_apply(
                        PowerSettings {
                            gpu_runtime_pm_auto: Some(gpu_pm),
                            ..Default::default()
                        },
                        ctx,
                    );
                }
            }

            if let Some(bl_name) = self.caps.backlight.as_ref().map(|b| b.name.clone()) {
                let mut pct = self.settings.screen_backlight_pct.unwrap_or(50);
                ui.horizontal(|ui| {
                    ui.label(format!("Screen Backlight ({}):", bl_name));
                    let resp = ui.add(egui::Slider::new(&mut pct, 1..=100).suffix("%"));
                    self.settings.screen_backlight_pct = Some(pct);
                    if resp.drag_stopped() || (resp.changed() && !resp.dragged()) {
                        self.dispatch_apply(
                            PowerSettings {
                                screen_backlight_pct: Some(pct),
                                ..Default::default()
                            },
                            ctx,
                        );
                    }
                });
            }

            if let Some(kbd_name) = self.caps.kbd_backlight.as_ref().map(|k| k.name.clone()) {
                let mut pct = self.settings.kbd_backlight_pct.unwrap_or(0);
                ui.horizontal(|ui| {
                    ui.label(format!("Keyboard Backlight ({}):", kbd_name));
                    let resp = ui.add(egui::Slider::new(&mut pct, 0..=100).suffix("%"));
                    self.settings.kbd_backlight_pct = Some(pct);
                    if resp.drag_stopped() || (resp.changed() && !resp.dragged()) {
                        self.dispatch_apply(
                            PowerSettings {
                                kbd_backlight_pct: Some(pct),
                                ..Default::default()
                            },
                            ctx,
                        );
                    }
                    if ui.button("Off").clicked() {
                        self.settings.kbd_backlight_pct = Some(0);
                        self.dispatch_apply(
                            PowerSettings {
                                kbd_backlight_pct: Some(0),
                                ..Default::default()
                            },
                            ctx,
                        );
                    }
                });
            }
        });
    }

    fn render_radios_card(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let has_any = !self.caps.wlan_rfkill_paths.is_empty()
            || self.caps.wlan_iface.is_some()
            || self.caps.iwlwifi_power_save_path.is_some()
            || !self.caps.bt_rfkill_paths.is_empty()
            || !self.caps.pci_pm_devices.is_empty()
            || self.caps.pcie_aspm_path.is_some()
            || !self.caps.eth_wakeup_paths.is_empty();

        if !has_any {
            return;
        }

        card_frame(ui, |ui| {
            card_title(ui, "Radios, PCIe & Network (rfkill / PCI)");

            if !self.caps.wlan_rfkill_paths.is_empty() {
                let mut wifi = self.settings.wifi_enabled.unwrap_or(true);
                if ui.checkbox(&mut wifi, "Wi-Fi Radio Enabled").changed() {
                    self.settings.wifi_enabled = Some(wifi);
                    self.dispatch_apply(
                        PowerSettings {
                            wifi_enabled: Some(wifi),
                            ..Default::default()
                        },
                        ctx,
                    );
                }
            }

            if self.caps.wlan_iface.is_some() || self.caps.iwlwifi_power_save_path.is_some() {
                let mut wifi_ps = self.settings.wifi_power_save.unwrap_or(false);
                if ui
                    .checkbox(&mut wifi_ps, "Wi-Fi Power Saving Mode (iw / iwlwifi)")
                    .changed()
                {
                    self.settings.wifi_power_save = Some(wifi_ps);
                    self.dispatch_apply(
                        PowerSettings {
                            wifi_power_save: Some(wifi_ps),
                            ..Default::default()
                        },
                        ctx,
                    );
                }
            }

            if !self.caps.bt_rfkill_paths.is_empty() {
                let mut bt = self.settings.bluetooth_enabled.unwrap_or(true);
                if ui
                    .checkbox(&mut bt, "Bluetooth Radio Enabled (rfkill + USB suspend)")
                    .changed()
                {
                    self.settings.bluetooth_enabled = Some(bt);
                    self.dispatch_apply(
                        PowerSettings {
                            bluetooth_enabled: Some(bt),
                            ..Default::default()
                        },
                        ctx,
                    );
                }
            }

            if !self.caps.pci_pm_devices.is_empty() {
                let mut pci_auto = self.settings.pci_runtime_pm_auto.unwrap_or(true);
                let label = format!(
                    "Ethernet / Card Reader Runtime PM = auto ({} devices)",
                    self.caps.pci_pm_devices.len()
                );
                if ui.checkbox(&mut pci_auto, label).changed() {
                    self.settings.pci_runtime_pm_auto = Some(pci_auto);
                    self.dispatch_apply(
                        PowerSettings {
                            pci_runtime_pm_auto: Some(pci_auto),
                            ..Default::default()
                        },
                        ctx,
                    );
                }
            }

            if self.caps.pcie_aspm_path.is_some() {
                let mut aspm = self.settings.pcie_aspm_powersupersave.unwrap_or(false);
                if ui
                    .checkbox(&mut aspm, "PCIe ASPM Policy = powersupersave")
                    .changed()
                {
                    self.settings.pcie_aspm_powersupersave = Some(aspm);
                    self.dispatch_apply(
                        PowerSettings {
                            pcie_aspm_powersupersave: Some(aspm),
                            ..Default::default()
                        },
                        ctx,
                    );
                }
            }

            if !self.caps.eth_wakeup_paths.is_empty() {
                let mut wol_off = self.settings.eth_wol_disabled.unwrap_or(false);
                if ui
                    .checkbox(&mut wol_off, "Disable Ethernet Wake-on-LAN (wakeup=disabled)")
                    .changed()
                {
                    self.settings.eth_wol_disabled = Some(wol_off);
                    self.dispatch_apply(
                        PowerSettings {
                            eth_wol_disabled: Some(wol_off),
                            ..Default::default()
                        },
                        ctx,
                    );
                }
            }
        });
    }

    fn render_peripherals_and_kernel_card(&mut self, ui: &mut Ui, ctx: &egui::Context) {
        let has_cam = self
            .caps
            .usb_killable_devices
            .iter()
            .any(|d| d.kind == UsbPeripheralKind::Camera);
        let has_fp = self
            .caps
            .usb_killable_devices
            .iter()
            .any(|d| d.kind == UsbPeripheralKind::Fingerprint);
        let has_any = self.caps.snd_hda_power_save.is_some()
            || has_cam
            || has_fp
            || !self.caps.sata_lpm_paths.is_empty()
            || self.caps.usb_autosuspend_path.is_some()
            || self.caps.vm_laptop_mode_path.is_some()
            || self.caps.nmi_watchdog_path.is_some();

        if !has_any {
            return;
        }

        card_frame(ui, |ui| {
            card_title(ui, "Audio, Peripherals & Kernel Tunables");

            if self.caps.snd_hda_power_save.is_some() {
                let mut audio_ps = self.settings.audio_power_save.unwrap_or(false);
                if ui
                    .checkbox(
                        &mut audio_ps,
                        "Speaker / Audio Codec Power Save (snd_hda_intel 1s timeout)",
                    )
                    .changed()
                {
                    self.settings.audio_power_save = Some(audio_ps);
                    self.dispatch_apply(
                        PowerSettings {
                            audio_power_save: Some(audio_ps),
                            ..Default::default()
                        },
                        ctx,
                    );
                }
            }

            if has_cam {
                let mut cam = self.settings.usb_camera_enabled.unwrap_or(true);
                if ui
                    .checkbox(&mut cam, "Webcam Enabled (uncheck to cut USB power)")
                    .changed()
                {
                    self.settings.usb_camera_enabled = Some(cam);
                    self.dispatch_apply(
                        PowerSettings {
                            usb_camera_enabled: Some(cam),
                            ..Default::default()
                        },
                        ctx,
                    );
                }
            }

            if has_fp {
                let mut fp = self.settings.usb_fingerprint_enabled.unwrap_or(true);
                if ui
                    .checkbox(
                        &mut fp,
                        "Fingerprint / Biometric Reader Enabled (uncheck to cut USB power)",
                    )
                    .changed()
                {
                    self.settings.usb_fingerprint_enabled = Some(fp);
                    self.dispatch_apply(
                        PowerSettings {
                            usb_fingerprint_enabled: Some(fp),
                            ..Default::default()
                        },
                        ctx,
                    );
                }
            }

            if !self.caps.sata_lpm_paths.is_empty() {
                let mut lpm = self.settings.sata_lpm_med_power.unwrap_or(false);
                if ui
                    .checkbox(&mut lpm, "SATA Link Power Management (med_power_with_dipm)")
                    .changed()
                {
                    self.settings.sata_lpm_med_power = Some(lpm);
                    self.dispatch_apply(
                        PowerSettings {
                            sata_lpm_med_power: Some(lpm),
                            ..Default::default()
                        },
                        ctx,
                    );
                }
            }

            if self.caps.usb_autosuspend_path.is_some() {
                let mut usb_auto = self.settings.usb_autosuspend_1s.unwrap_or(false);
                if ui
                    .checkbox(&mut usb_auto, "Aggressive USB Autosuspend (1s idle delay)")
                    .changed()
                {
                    self.settings.usb_autosuspend_1s = Some(usb_auto);
                    self.dispatch_apply(
                        PowerSettings {
                            usb_autosuspend_1s: Some(usb_auto),
                            ..Default::default()
                        },
                        ctx,
                    );
                }
            }

            if self.caps.vm_laptop_mode_path.is_some() {
                let mut laptop = self.settings.vm_laptop_mode.unwrap_or(false);
                if ui
                    .checkbox(
                        &mut laptop,
                        "VM Laptop Mode (batch disk writes, 15s dirty writeback)",
                    )
                    .changed()
                {
                    self.settings.vm_laptop_mode = Some(laptop);
                    self.dispatch_apply(
                        PowerSettings {
                            vm_laptop_mode: Some(laptop),
                            ..Default::default()
                        },
                        ctx,
                    );
                }
            }

            if self.caps.nmi_watchdog_path.is_some() {
                let mut nmi_off = self.settings.nmi_watchdog_disabled.unwrap_or(false);
                if ui
                    .checkbox(
                        &mut nmi_off,
                        "Disable NMI Watchdog (reduce periodic PMU interrupts)",
                    )
                    .changed()
                {
                    self.settings.nmi_watchdog_disabled = Some(nmi_off);
                    self.dispatch_apply(
                        PowerSettings {
                            nmi_watchdog_disabled: Some(nmi_off),
                            ..Default::default()
                        },
                        ctx,
                    );
                }
            }
        });
    }
}

impl eframe::App for PowerLpApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.needs_sync.swap(false, Ordering::SeqCst) {
            self.settings = read_current_settings(&self.caps);
        }

        egui::TopBottomPanel::top("header_bar")
            .frame(
                egui::Frame::none()
                    .fill(BG_DARK)
                    .inner_margin(egui::Margin::symmetric(14.0, 10.0)),
            )
            .show(ctx, |ui| {
                self.render_header(ui);
            });

        egui::TopBottomPanel::bottom("status_bar")
            .frame(
                egui::Frame::none()
                    .fill(Color32::from_rgb(13, 16, 22))
                    .inner_margin(egui::Margin::symmetric(14.0, 7.0)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let status = self.apply_status.lock().unwrap().clone();
                    match status {
                        ApplyStatus::Idle => {
                            ui.label(
                                RichText::new(
                                    "Ready — running unprivileged; root used only on apply via pkexec.",
                                )
                                .size(12.0)
                                .color(TEXT_MUTED),
                            );
                        }
                        ApplyStatus::Applying => {
                            ui.spinner();
                            ui.label(
                                RichText::new("Applying hardware settings via pkexec...")
                                    .size(12.0)
                                    .color(ACCENT_CYAN),
                            );
                        }
                        ApplyStatus::Success(msg) => {
                            ui.label(
                                RichText::new(format!("✓ {}", msg))
                                    .size(12.0)
                                    .color(ACCENT_GREEN),
                            );
                        }
                        ApplyStatus::Error(err) => {
                            ui.label(
                                RichText::new(format!("✗ {}", err))
                                    .size(12.0)
                                    .color(ACCENT_RED),
                            );
                        }
                    }
                });
            });

        egui::CentralPanel::default()
            .frame(
                egui::Frame::none()
                    .fill(BG_DARK)
                    .inner_margin(egui::Margin::symmetric(14.0, 8.0)),
            )
            .show(ctx, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    self.render_telemetry_dashboard(ui);
                    ui.add_space(8.0);
                    self.render_presets_and_tabs(ui, ctx);
                    ui.add_space(8.0);

                    match self.active_tab {
                        ControlTab::All => {
                            self.render_cpu_card(ui, ctx);
                            ui.add_space(8.0);
                            self.render_fan_card(ui, ctx);
                            ui.add_space(8.0);
                            self.render_gpu_and_lighting_card(ui, ctx);
                            ui.add_space(8.0);
                            self.render_radios_card(ui, ctx);
                            ui.add_space(8.0);
                            self.render_peripherals_and_kernel_card(ui, ctx);
                        }
                        ControlTab::CpuThermal => {
                            self.render_cpu_card(ui, ctx);
                            ui.add_space(8.0);
                            self.render_fan_card(ui, ctx);
                        }
                        ControlTab::GpuDisplay => self.render_gpu_and_lighting_card(ui, ctx),
                        ControlTab::RadiosPci => self.render_radios_card(ui, ctx),
                        ControlTab::PeripheralsKernel => {
                            self.render_peripherals_and_kernel_card(ui, ctx)
                        }
                    }
                });
            });
    }
}

fn configure_style(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = BG_DARK;
    visuals.window_fill = BG_DARK;
    visuals.widgets.noninteractive.bg_fill = CARD_BG;
    visuals.widgets.inactive.bg_fill = Color32::from_rgb(35, 42, 56);
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(48, 58, 76);
    visuals.widgets.active.bg_fill = Color32::from_rgb(59, 130, 246);
    visuals.selection.bg_fill = Color32::from_rgb(37, 99, 235);
    ctx.set_visuals(visuals);
}

fn card_frame(ui: &mut Ui, add_contents: impl FnOnce(&mut Ui)) {
    egui::Frame::none()
        .fill(CARD_BG)
        .stroke(Stroke::new(1.0_f32, CARD_BORDER))
        .inner_margin(egui::Margin::same(14.0))
        .rounding(egui::Rounding::same(10.0))
        .show(ui, add_contents);
}

fn card_title(ui: &mut Ui, title: &str) {
    ui.label(RichText::new(title).size(15.5).strong().color(Color32::WHITE));
    ui.add_space(6.0);
}

fn merge_settings(dst: &mut PowerSettings, src: &PowerSettings) {
    if src.conservation_mode.is_some() {
        dst.conservation_mode = src.conservation_mode;
    }
    if src.charge_end_threshold.is_some() {
        dst.charge_end_threshold = src.charge_end_threshold;
    }
    if src.platform_profile.is_some() {
        dst.platform_profile = src.platform_profile.clone();
    }
    if src.ideapad_fan_mode.is_some() {
        dst.ideapad_fan_mode = src.ideapad_fan_mode;
    }
    if src.legion_powermode.is_some() {
        dst.legion_powermode = src.legion_powermode;
    }
    if src.legion_fan_fullspeed.is_some() {
        dst.legion_fan_fullspeed = src.legion_fan_fullspeed;
    }
    for (k, v) in &src.hwmon_fans {
        let entry = dst.hwmon_fans.entry(k.clone()).or_default();
        if v.manual.is_some() {
            entry.manual = v.manual;
        }
        if v.speed_pct.is_some() {
            entry.speed_pct = v.speed_pct;
        }
    }
    for (k, &v) in &src.acpi_fan_states {
        dst.acpi_fan_states.insert(k.clone(), v);
    }
    if src.turbo_boost.is_some() {
        dst.turbo_boost = src.turbo_boost;
    }
    if src.smt_enabled.is_some() {
        dst.smt_enabled = src.smt_enabled;
    }
    if src.active_cpu_cores.is_some() {
        dst.active_cpu_cores = src.active_cpu_cores;
    }
    if src.cpu_governor.is_some() {
        dst.cpu_governor = src.cpu_governor.clone();
    }
    if src.cpu_epp.is_some() {
        dst.cpu_epp = src.cpu_epp.clone();
    }
    if src.max_cpu_freq_khz.is_some() {
        dst.max_cpu_freq_khz = src.max_cpu_freq_khz;
    }
    if src.rapl_limit_watts.is_some() {
        dst.rapl_limit_watts = src.rapl_limit_watts;
    }
    if src.intel_gpu_max_mhz.is_some() {
        dst.intel_gpu_max_mhz = src.intel_gpu_max_mhz;
    }
    if src.amd_gpu_dpm_level.is_some() {
        dst.amd_gpu_dpm_level = src.amd_gpu_dpm_level.clone();
    }
    if src.gpu_runtime_pm_auto.is_some() {
        dst.gpu_runtime_pm_auto = src.gpu_runtime_pm_auto;
    }
    if src.wifi_enabled.is_some() {
        dst.wifi_enabled = src.wifi_enabled;
    }
    if src.wifi_power_save.is_some() {
        dst.wifi_power_save = src.wifi_power_save;
    }
    if src.bluetooth_enabled.is_some() {
        dst.bluetooth_enabled = src.bluetooth_enabled;
    }
    if src.pci_runtime_pm_auto.is_some() {
        dst.pci_runtime_pm_auto = src.pci_runtime_pm_auto;
    }
    if src.pcie_aspm_powersupersave.is_some() {
        dst.pcie_aspm_powersupersave = src.pcie_aspm_powersupersave;
    }
    if src.eth_wol_disabled.is_some() {
        dst.eth_wol_disabled = src.eth_wol_disabled;
    }
    if src.screen_backlight_pct.is_some() {
        dst.screen_backlight_pct = src.screen_backlight_pct;
    }
    if src.kbd_backlight_pct.is_some() {
        dst.kbd_backlight_pct = src.kbd_backlight_pct;
    }
    if src.audio_power_save.is_some() {
        dst.audio_power_save = src.audio_power_save;
    }
    if src.usb_camera_enabled.is_some() {
        dst.usb_camera_enabled = src.usb_camera_enabled;
    }
    if src.usb_fingerprint_enabled.is_some() {
        dst.usb_fingerprint_enabled = src.usb_fingerprint_enabled;
    }
    if src.sata_lpm_med_power.is_some() {
        dst.sata_lpm_med_power = src.sata_lpm_med_power;
    }
    if src.usb_autosuspend_1s.is_some() {
        dst.usb_autosuspend_1s = src.usb_autosuspend_1s;
    }
    if src.vm_laptop_mode.is_some() {
        dst.vm_laptop_mode = src.vm_laptop_mode;
    }
    if src.nmi_watchdog_disabled.is_some() {
        dst.nmi_watchdog_disabled = src.nmi_watchdog_disabled;
    }
}

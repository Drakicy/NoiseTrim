use std::{
    collections::{BTreeMap, VecDeque},
    time::Duration,
};

use eframe::egui::{
    self, Align, Align2, Button, Color32, CornerRadius, FontId, Frame, Layout, Margin, Rect,
    Response, RichText, Sense, Shape, Stroke, StrokeKind, Ui, WidgetInfo, WidgetType, pos2, vec2,
};
use serde::{Deserialize, Serialize};

use noisetrim::{
    audio::{Devices, Dropouts, Endpoint, Route, Session, State},
    dsp::{
        FLOOR_DB, FULL_ATTENUATION_DB, Levels, MAX_GAIN_DB, MIN_GAIN_DB, NoiseReductionMode,
        Params,
        silero::{FRAME_MS, MAX_CLOSE_FRAMES, MIN_CLOSE_FRAMES},
    },
};

use crate::{
    APP_NAME, WINDOW_HEIGHT, WINDOW_WIDTH,
    reopen::Reopen,
    startup,
    tray::Tray,
    updates::{Status, Updates, releases_url},
};

const BG: Color32 = Color32::from_rgb(15, 20, 32);
const CARD: Color32 = Color32::from_rgb(24, 31, 47);
const BORDER: Color32 = Color32::from_rgb(46, 58, 79);
const BUTTON: Color32 = Color32::from_rgb(39, 51, 72);
const BUTTON_HOVER: Color32 = Color32::from_rgb(51, 66, 94);
const FIELD: Color32 = Color32::from_rgb(12, 17, 28);
const FIELD_HOVER: Color32 = Color32::from_rgb(20, 27, 43);
const LISTEN_COLOR: Color32 = Color32::from_rgb(255, 215, 101);
const GRID: Color32 = Color32::from_rgb(35, 44, 62);
const TEXT: Color32 = Color32::from_rgb(239, 244, 254);
const MUTED: Color32 = Color32::from_rgb(162, 175, 199);
const IN: Color32 = Color32::from_rgb(153, 165, 255);
const OUT: Color32 = Color32::from_rgb(92, 224, 184);
const INPUT_FILL: Color32 = Color32::from_rgba_unmultiplied_const(IN.r(), IN.g(), IN.b(), 80);
const OUTPUT_LINE_WIDTH: f32 = 2.5;
const WARNING: Color32 = Color32::from_rgb(255, 181, 139);
const WINDOW_MARGIN: Margin = Margin::symmetric(18, 12);
const PROCESSING_WIDTH: f32 = 350.0;
const PARAMETER_LABEL_WIDTH: f32 = 105.0;
const PARAMETER_VALUE_WIDTH: f32 = 66.0;
const CONTROL_ROW_HEIGHT: f32 = 28.0;
const DEVICE_LABEL_WIDTH: f32 = 100.0;
const MODE_SWITCH_WIDTH: f32 = 152.0;
const CONTROL_HEADER_HEIGHT: f32 = 46.0;
const STAGE_HEADER_HEIGHT: f32 = 28.0;
const HISTORY: usize = 120;
const DISPLAY_FLOOR_DBFS: f32 = -60.0;
const DBFS_TICKS: [(f32, &str); 5] = [
    (DISPLAY_FLOOR_DBFS, "−60"),
    (-45.0, "−45"),
    (-30.0, "−30"),
    (-15.0, "−15"),
    (0.0, "0"),
];
const SETTINGS_KEY: &str = "mic-cleaner-preferences";

#[derive(Serialize, Deserialize)]
#[serde(default)]
struct Preferences {
    input: Option<String>,
    route: Option<Route>,
    listeners: BTreeMap<String, String>,
    virtual_mic_listener: bool,
    params: Params,
    power_on: bool,
    automatic_update_checks: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            input: None,
            route: Route::default_route(),
            listeners: BTreeMap::new(),
            virtual_mic_listener: false,
            params: Params::default(),
            power_on: false,
            automatic_update_checks: true,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Off,
    On,
    Test,
}

pub struct NoiseTrim {
    icon: egui::TextureHandle,
    tray: Tray,
    fit_initial_window: bool,
    preferences: Preferences,
    devices: Devices,
    session: Option<Session>,
    mode: Mode,
    pending_start: bool,
    history: VecDeque<Levels>,
    meter: f32,
    startup_enabled: Option<bool>,
    startup_error: Option<String>,
    updates: Updates,
    error: Option<String>,
}

impl NoiseTrim {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        icon: &egui::IconData,
        start_in_tray: bool,
        reopen: Option<Reopen>,
    ) -> Self {
        let mut visuals = egui::Visuals::dark();
        visuals.override_text_color = Some(TEXT);
        visuals.panel_fill = BG;
        visuals.window_fill = CARD;
        visuals.window_stroke = Stroke::new(1.0, BORDER);
        visuals.extreme_bg_color = BG;
        visuals.selection.bg_fill = Color32::from_rgb(49, 64, 106);
        visuals.widgets.inactive.bg_fill = BUTTON;
        visuals.widgets.inactive.weak_bg_fill = BUTTON;
        visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER);
        visuals.widgets.hovered.bg_fill = BUTTON_HOVER;
        visuals.widgets.hovered.weak_bg_fill = BUTTON_HOVER;
        visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, IN);
        visuals.widgets.active.bg_fill = BUTTON_HOVER;
        visuals.widgets.active.weak_bg_fill = BUTTON_HOVER;
        visuals.widgets.active.bg_stroke = Stroke::new(1.0, OUT);
        for widget in [
            &mut visuals.widgets.inactive,
            &mut visuals.widgets.hovered,
            &mut visuals.widgets.active,
            &mut visuals.widgets.open,
        ] {
            widget.corner_radius = CornerRadius::same(6);
        }
        cc.egui_ctx.set_theme(egui::Theme::Dark);
        cc.egui_ctx.set_visuals(visuals);
        cc.egui_ctx.style_mut_of(egui::Theme::Dark, |style| {
            style.spacing.item_spacing = vec2(8.0, 9.0);
            style.spacing.button_padding = vec2(9.0, 6.0);
            style.spacing.interact_size.y = 25.0;
            style
                .text_styles
                .insert(egui::TextStyle::Body, FontId::proportional(14.0));
            style
                .text_styles
                .insert(egui::TextStyle::Button, FontId::proportional(14.0));
        });

        let mut preferences: Preferences = cc
            .storage
            .and_then(|store| eframe::get_value(store, SETTINGS_KEY))
            .unwrap_or_default();
        if preferences.route == Some(Route::VirtualMic) {
            preferences.route = Route::default_route();
        }
        let tray = Tray::new(cc, icon, start_in_tray, reopen);
        let icon = cc.egui_ctx.load_texture(
            "NoiseTrim icon",
            egui::ColorImage::from_rgba_unmultiplied(
                [icon.width as usize, icon.height as usize],
                &icon.rgba,
            ),
            egui::TextureOptions::LINEAR.with_mipmap_mode(Some(egui::TextureFilter::Linear)),
        );
        let mut app = Self {
            icon,
            tray,
            fit_initial_window: true,
            mode: if preferences.power_on {
                Mode::On
            } else {
                Mode::Off
            },
            pending_start: preferences.power_on,
            preferences,
            devices: Devices::default(),
            session: None,
            history: VecDeque::with_capacity(HISTORY),
            meter: FLOOR_DB,
            startup_enabled: None,
            startup_error: None,
            updates: Updates::default(),
            error: None,
        };
        app.preferences.params = app.preferences.params.sanitized();
        app.refresh_startup_setting();
        app.refresh_devices();
        app
    }

    fn refresh_devices(&mut self) {
        self.devices = Devices::query();
        // A virtual cable can become the Windows default recording device.
        // Choose the physical microphone explicitly on Windows.
        #[cfg(not(target_os = "windows"))]
        if self.preferences.input.is_none() {
            self.preferences.input = self.devices.default_input.clone();
        }
    }

    fn state(&self) -> Option<State> {
        self.session.as_ref().map(|session| session.state)
    }

    fn has_input(&self) -> bool {
        self.preferences
            .input
            .as_ref()
            .is_some_and(|id| self.devices.inputs.iter().any(|device| device.id == *id))
    }

    fn listener_id(&self) -> Option<&str> {
        let Some(Route::Hardware(output)) = &self.preferences.route else {
            return None;
        };
        self.preferences.listeners.get(output).map(String::as_str)
    }

    fn listener_available(&self) -> bool {
        self.listener_id().is_none_or(|id| {
            self.preferences.input.as_deref() != Some(id)
                && self.devices.listeners.iter().any(|device| device.id == id)
        })
    }

    fn can_start(&self) -> bool {
        self.has_input()
            && self.listener_available()
            && match &self.preferences.route {
                Some(Route::Hardware(id)) => {
                    self.devices.outputs.iter().any(|device| device.id == *id)
                }
                Some(Route::VirtualMic) => Route::default_route().is_some(),
                None => false,
            }
    }

    fn set_mode(&mut self, mode: Mode) {
        if self.mode == mode {
            return;
        }
        self.mode = mode;
        self.preferences.power_on = mode == Mode::On;
        self.pending_start = mode != Mode::Off;
        self.error = None;
        if let Some(session) = &mut self.session {
            session.stop();
        }
    }

    fn start_pending_session(&mut self, ctx: &egui::Context) {
        if !self.pending_start || self.session.is_some() {
            return;
        }
        let Some(input) = &self.preferences.input else {
            return;
        };
        let ctx = ctx.clone();
        let wake = move || ctx.request_repaint();
        let params = self.preferences.params;
        let result = match (self.mode, &self.preferences.route) {
            (Mode::On, Some(Route::VirtualMic)) if self.preferences.virtual_mic_listener => {
                Session::start_virtual_mic_with_listener(input.clone(), params, wake)
            }
            (Mode::On, Some(route)) => Session::start_with_listener(
                input.clone(),
                route.clone(),
                self.listener_id().map(str::to_owned),
                params,
                wake,
            ),
            (Mode::Test, _) => Session::start_listening(input.clone(), params, wake),
            _ => return,
        };
        self.pending_start = false;
        self.history.clear();
        self.meter = FLOOR_DB;
        self.error = None;
        match result {
            Ok(session) => self.session = Some(session),
            Err(error) => self.error = Some(format!("{error:#}")),
        }
    }

    fn update_audio(&mut self, ctx: &egui::Context) {
        let mut reconnected = false;
        if let Some(session) = &mut self.session {
            let visible = !self.tray.hidden();
            session.set_metering(visible);
            let previous = session.state;
            session.update(self.preferences.params);
            reconnected = previous == State::Reconnecting
                && matches!(session.state, State::Running | State::WaitingForListener);
            while let Ok(levels) = session.levels.pop() {
                if visible {
                    if self.history.len() == HISTORY {
                        self.history.pop_front();
                    }
                    self.history.push_back(levels);
                }
            }
            if visible && session.state == State::Running {
                self.meter = session.output_db().max(self.meter - 2.0);
            } else {
                self.meter = FLOOR_DB;
                if !visible || previous == State::Running {
                    self.history.clear();
                }
            }
            if session.is_finished() {
                if let Some(error) = session.error.take() {
                    self.error = Some(error);
                }
                self.session = None;
                self.history.clear();
                self.meter = FLOOR_DB;
            } else if session.state == State::Running {
                if visible {
                    ctx.request_repaint_after(Duration::from_millis(50));
                }
            } else if matches!(
                session.state,
                State::Starting | State::Stopping | State::Failed
            ) {
                ctx.request_repaint_after(Duration::from_millis(100));
            }
        }
        if reconnected {
            self.refresh_devices();
        }
    }

    fn body(&mut self, ui: &mut Ui) {
        let gap = 14.0;
        let available = ui.available_width() - gap;
        let controls = available - PROCESSING_WIDTH;
        let height = ui
            .available_height()
            .min(WINDOW_HEIGHT - WINDOW_MARGIN.sum().y);
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for (width, draw_controls) in [(controls, true), (PROCESSING_WIDTH, false)] {
                ui.allocate_ui_with_layout(
                    vec2(width, height),
                    Layout::top_down(Align::Min),
                    |ui| {
                        ui.set_width(width);
                        ui.spacing_mut().item_spacing = vec2(8.0, 5.0);
                        ui.allocate_ui_with_layout(
                            vec2(width, 31.0),
                            Layout::left_to_right(Align::Center),
                            |ui| {
                                if draw_controls {
                                    self.heading(ui);
                                } else {
                                    Self::graph_legend(ui);
                                }
                            },
                        );
                        ui.add_space(2.0);
                        if draw_controls {
                            self.controls(ui);
                            self.app_settings(ui);
                        } else {
                            self.stages(ui);
                        }
                    },
                );
            }
        });
    }

    fn heading(&self, ui: &mut Ui) {
        ui.image((self.icon.id(), vec2(31.0, 31.0)));
        ui.label(RichText::new(APP_NAME).size(21.0).strong());
    }

    fn controls(&mut self, ui: &mut Ui) {
        // The extra space can be used by a warning when one needs to be shown.
        let section_gap = if self.error.is_some() || self.startup_error.is_some() {
            0.0
        } else {
            7.0
        };
        let state = self.state();
        let (title, help, status) = match state {
            Some(State::Starting) => ("Starting…", "Preparing the audio models", IN),
            Some(State::Reconnecting) => (
                "Reconnecting audio",
                "Waiting for your selected audio devices.",
                IN,
            ),
            Some(State::WaitingForListener) => (
                "Waiting for listener",
                "Record from the listener device in your other app.",
                IN,
            ),
            Some(State::Running) if self.mode == Mode::Test => (
                "Testing microphone",
                "Playing cleaned audio through your default output.",
                LISTEN_COLOR,
            ),
            Some(State::Running) => ("Processing audio", "Your cleaned microphone is live.", OUT),
            Some(State::Stopping) => ("Stopping…", "Closing audio streams", MUTED),
            Some(State::Failed) => ("Audio stopped", "Review the error below.", WARNING),
            None if self.mode != Mode::Off && self.error.is_some() => (
                "Audio stopped",
                "Select Off, then choose a mode to retry.",
                WARNING,
            ),
            None if self.mode == Mode::On && !self.listener_available() => (
                "Listener unavailable",
                "Choose a listener device different from Input device.",
                WARNING,
            ),
            None if self.mode == Mode::On && !self.can_start() => (
                "Mic unavailable",
                "Connect a microphone and choose an output.",
                WARNING,
            ),
            #[cfg(target_os = "windows")]
            None if self.preferences.route.is_none() => (
                "Microphone off",
                "For calls, choose a virtual cable as the output.",
                MUTED,
            ),
            None if !self.can_start() => (
                "Microphone off",
                "Connect a microphone and choose an output.",
                MUTED,
            ),
            None => (
                "Microphone off",
                "Turn on when you’re ready to route audio.",
                MUTED,
            ),
        };

        card().show(ui, |ui| {
            ui.allocate_ui_with_layout(
                vec2(ui.available_width(), CONTROL_HEADER_HEIGHT),
                Layout::left_to_right(Align::Center),
                |ui| {
                    let (dot, _) = ui.allocate_exact_size(vec2(7.0, 7.0), Sense::hover());
                    ui.painter().circle_filled(dot.center(), 3.5, status);
                    let title_width = (ui.available_width() - MODE_SWITCH_WIDTH - 8.0).max(0.0);
                    ui.allocate_ui_with_layout(
                        vec2(title_width, CONTROL_HEADER_HEIGHT),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            ui.set_min_width(title_width);
                            ui.add(
                                egui::Label::new(RichText::new(title).size(17.0).strong())
                                    .truncate(),
                            );
                        },
                    );
                    if let Some(mode) =
                        mode_switch(ui, self.mode, self.can_start(), self.has_input())
                    {
                        self.set_mode(mode);
                        ui.ctx().request_repaint();
                    }
                },
            );
            ui.label(RichText::new(help).color(MUTED).size(12.0));
        });
        if let Some(error) = &self.error {
            ui.add(egui::Label::new(RichText::new(error).size(12.0).color(WARNING)).truncate())
                .on_hover_text(error);
        }

        ui.add_space(section_gap);
        ui.add_enabled_ui(self.session.is_none(), |ui| self.routing(ui));
        ui.add_space(section_gap);
        card().show(ui, |ui| {
            level_meter(
                ui,
                self.meter,
                self.state() == Some(State::Running),
                self.session.as_ref().map(Session::dropouts),
            );
            ui.columns(2, |columns| {
                let params = &mut self.preferences.params;
                gain_control(&mut columns[0], "Input gain", &mut params.input_gain_db);
                gain_control(&mut columns[1], "Output gain", &mut params.output_gain_db);
            });
        });
        ui.add_space(section_gap);
    }

    fn routing(&mut self, ui: &mut Ui) {
        let input_label = self
            .preferences
            .input
            .as_ref()
            .and_then(|id| {
                self.devices
                    .inputs
                    .iter()
                    .find(|endpoint| endpoint.id == *id)
            })
            .map(|endpoint| endpoint.name.as_str())
            .unwrap_or(if self.preferences.input.is_some() {
                "Unavailable microphone"
            } else {
                "Choose microphone"
            });
        let output_label = self
            .preferences
            .route
            .as_ref()
            .map(|route| route.label(&self.devices.outputs))
            .unwrap_or_else(|| "Choose output".into());
        #[cfg(target_os = "windows")]
        let output_help =
            "Choose the cable’s playback device. In your other app, choose its recording device.";
        #[cfg(not(target_os = "windows"))]
        let output_help = "Where to send processed audio";
        Frame::new()
            .inner_margin(Margin::symmetric(14, 0))
            .show(ui, |ui| {
                let gap = ui.spacing().item_spacing.x;
                let width = (ui.available_width() - DEVICE_LABEL_WIDTH - gap).max(0.0);
                egui::Grid::new("routes")
                    .num_columns(2)
                    .spacing(vec2(gap, 7.0))
                    .show(ui, |ui| {
                        column_label(
                            ui,
                            RichText::new("Input device").color(MUTED),
                            DEVICE_LABEL_WIDTH,
                        )
                        .on_hover_text("Microphone to capture");
                        let input = editable(ui, |ui| {
                            egui::ComboBox::from_id_salt("input-device")
                                .selected_text(input_label)
                                .truncate()
                                .width(width)
                                .show_ui(ui, |ui| {
                                    if self.devices.inputs.is_empty() {
                                        ui.label("No microphones found");
                                    }
                                    for endpoint in &self.devices.inputs {
                                        ui.selectable_value(
                                            &mut self.preferences.input,
                                            Some(endpoint.id.clone()),
                                            &endpoint.name,
                                        );
                                    }
                                })
                        });
                        input.response.widget_info(|| {
                            WidgetInfo::labeled(
                                WidgetType::ComboBox,
                                ui.is_enabled(),
                                "Input device",
                            )
                        });
                        ui.end_row();

                        column_label(
                            ui,
                            RichText::new("Output device").color(MUTED),
                            DEVICE_LABEL_WIDTH,
                        )
                        .on_hover_text(output_help);
                        let output = editable(ui, |ui| {
                            egui::ComboBox::from_id_salt("output-device")
                                .selected_text(output_label)
                                .truncate()
                                .width(width)
                                .show_ui(ui, |ui| {
                                    if let Some(route) = Route::default_route() {
                                        ui.selectable_value(
                                            &mut self.preferences.route,
                                            Some(route.clone()),
                                            route.label(&[]),
                                        );
                                    }
                                    for endpoint in &self.devices.outputs {
                                        ui.selectable_value(
                                            &mut self.preferences.route,
                                            Some(Route::Hardware(endpoint.id.clone())),
                                            &endpoint.name,
                                        );
                                    }
                                })
                        });
                        output.response.widget_info(|| {
                            WidgetInfo::labeled(
                                WidgetType::ComboBox,
                                ui.is_enabled(),
                                "Output device",
                            )
                        });
                        ui.end_row();
                        Self::listener_picker(
                            ui,
                            width,
                            &mut self.preferences,
                            &self.devices.listeners,
                        );
                    });
            });
    }

    fn listener_picker(
        ui: &mut Ui,
        width: f32,
        preferences: &mut Preferences,
        devices: &[Endpoint],
    ) {
        let help = "Choose the recording device your other app uses, or None to process continuously while On.";
        let label = column_label(
            ui,
            RichText::new("Listener device").color(MUTED),
            DEVICE_LABEL_WIDTH,
        )
        .on_hover_text(help);
        let output = match &preferences.route {
            Some(Route::Hardware(id)) => Some(id),
            _ => None,
        };
        let virtual_mic =
            (preferences.route == Some(Route::VirtualMic)).then(|| Route::VirtualMic.label(&[]));
        let current = output.and_then(|id| preferences.listeners.get(id));
        let mut selected = current.cloned();
        let text = match current {
            Some(id) if Some(id) == preferences.input.as_ref() => "Choose another listener",
            Some(id) => devices
                .iter()
                .find(|endpoint| endpoint.id == *id)
                .map_or("Unavailable listener", |endpoint| endpoint.name.as_str()),
            None if preferences.virtual_mic_listener => virtual_mic.as_deref().unwrap_or("None"),
            None => "None",
        };
        ui.add_enabled_ui(preferences.route.is_some(), |ui| {
            editable(ui, |ui| {
                egui::ComboBox::from_id_salt("listener-device")
                    .selected_text(text)
                    .truncate()
                    .width(width)
                    .show_ui(ui, |ui| {
                        if let Some(name) = &virtual_mic {
                            ui.selectable_value(
                                &mut preferences.virtual_mic_listener,
                                false,
                                "None",
                            );
                            ui.selectable_value(&mut preferences.virtual_mic_listener, true, name);
                            return;
                        }
                        ui.selectable_value(&mut selected, None, "None");
                        for endpoint in devices {
                            if preferences.input.as_ref() != Some(&endpoint.id) {
                                ui.selectable_value(
                                    &mut selected,
                                    Some(endpoint.id.clone()),
                                    &endpoint.name,
                                );
                            }
                        }
                    })
                    .response
                    .labelled_by(label.id)
                    .on_hover_text(help);
            });
        });
        if let Some(output) = output
            && selected.as_ref() != current
        {
            if let Some(listener) = selected {
                preferences.listeners.insert(output.clone(), listener);
            } else {
                preferences.listeners.remove(output);
            }
        }
        ui.end_row();
    }

    fn graph_legend(ui: &mut Ui) {
        let (input_swatch, _) = ui.allocate_exact_size(vec2(13.0, 7.0), Sense::hover());
        ui.painter().rect_filled(input_swatch, 1, INPUT_FILL);
        ui.label(RichText::new("Input").size(12.0).color(MUTED));
        ui.add_space(7.0);
        let (output_swatch, _) = ui.allocate_exact_size(vec2(13.0, 7.0), Sense::hover());
        ui.painter().line_segment(
            [output_swatch.left_center(), output_swatch.right_center()],
            Stroke::new(OUTPUT_LINE_WIDTH, OUT),
        );
        ui.label(RichText::new("Output").size(12.0).color(MUTED));
    }

    fn stages(&mut self, ui: &mut Ui) {
        let params = &mut self.preferences.params;
        stage(
            ui,
            &self.history,
            0,
            false,
            |ui| stage_header(ui, "Low-cut filter", &mut params.high_pass, None),
            |ui| {
                slider(
                    ui,
                    "Cutoff",
                    egui::Slider::new(&mut params.cutoff, 40.0..=200.0)
                        .fixed_decimals(0)
                        .suffix(" Hz"),
                );
            },
        );
        stage(
            ui,
            &self.history,
            1,
            false,
            |ui| {
                stage_header(
                    ui,
                    "Noise reduction",
                    &mut params.denoise,
                    Some(&mut params.noise_mode),
                );
            },
            |ui| {
                slider(
                    ui,
                    "Strength",
                    egui::Slider::new(&mut params.attenuation, 0..=FULL_ATTENUATION_DB)
                        .suffix(" dB"),
                )
                .on_hover_text(
                    "0 dB bypasses noise reduction. 100 dB applies full noise reduction.",
                );
            },
        );
        let probability = self.history.back().and_then(|levels| levels.probability);
        stage(
            ui,
            &self.history,
            2,
            true,
            |ui| stage_header(ui, "Voice isolation", &mut params.gate, None),
            |ui| {
                speech_confidence(ui, &mut params.threshold, probability);
                speech_hold(ui, &mut params.close_frames);
            },
        );
    }

    fn check_updates(&mut self, ctx: &egui::Context) {
        let ctx = ctx.clone();
        self.updates.check(move || ctx.request_repaint());
    }

    fn refresh_startup_setting(&mut self) {
        match startup::enabled() {
            Ok(enabled) => {
                self.startup_enabled = Some(enabled);
                self.startup_error = None;
            }
            Err(error) => {
                self.startup_enabled = None;
                self.startup_error = Some(format!("{error:#}"));
            }
        }
    }

    fn app_settings(&mut self, ui: &mut Ui) {
        card().show(ui, |ui| {
            ui.set_min_height(ui.available_height());
            let button_height = (ui.text_style_height(&egui::TextStyle::Button)
                + 2.0 * ui.spacing().button_padding.y)
                .max(ui.spacing().interact_size.y);
            let warning_height = if self.startup_error.is_some() { 18.0 } else { 0.0 };
            let footer_gap = 16.0;
            let content_height = 22.0 + 4.0 * button_height
                + 6.0 * ui.spacing().item_spacing.y + warning_height + footer_gap;
            let row_gap = ((ui.available_height() - content_height) / 3.0).max(0.0);
            ui.label(RichText::new("App settings").size(15.0).strong());

            ui.add_space(row_gap);
            control_row(ui, |ui| {
                let label = "Start with the system";
                ui.label(label);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let enabled = self.startup_enabled.unwrap_or(false);
                    if ui.add_enabled_ui(startup::SUPPORTED && self.startup_enabled.is_some(), |ui| {
                        on_off(ui, label, enabled)
                    }).inner.on_hover_text("Start NoiseTrim in the system tray when you sign in.").clicked() {
                        match startup::set_enabled(!enabled) {
                            Ok(()) => self.refresh_startup_setting(),
                            Err(error) => self.startup_error = Some(format!("{error:#}")),
                        }
                    }
                });
            });
            if let Some(error) = &self.startup_error {
                ui.label(RichText::new("Couldn't access the startup setting.").color(WARNING).size(12.0))
                    .on_hover_text(error);
            }

            let updates_supported = self.updates.status != Status::Unsupported;
            ui.add_space(row_gap);
            control_row(ui, |ui| {
                ui.label("Check for updates automatically");
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let enabled = self.preferences.automatic_update_checks;
                    if ui.add_enabled_ui(updates_supported, |ui| {
                        on_off(ui, "Check for updates automatically", enabled)
                    }).inner.clicked() {
                        self.preferences.automatic_update_checks = !enabled;
                        if !enabled {
                            self.check_updates(ui.ctx());
                        }
                    }
                });
            });
            ui.add_space(row_gap);
            let check_row = ui.horizontal(|ui| {
                if matches!(self.updates.status, Status::Available(_)) {
                    if ui.add(Button::new(RichText::new("Update now").color(BG).strong()).fill(OUT))
                        .on_hover_text("Download, install, and restart NoiseTrim.")
                        .clicked()
                    {
                        let ctx = ui.ctx().clone();
                        self.updates.download(move || ctx.request_repaint());
                    }
                } else {
                    let (label, enabled) = match self.updates.status {
                        Status::Downloading => ("Updating…", false),
                        Status::Restarting => ("Restarting…", false),
                        Status::Checking | Status::Unsupported => ("Check now", false),
                        _ => ("Check now", true),
                    };
                    if ui.add_enabled(enabled, Button::new(label)).clicked() {
                        self.check_updates(ui.ctx());
                    }
                }
                let status = match &self.updates.status {
                    Status::Idle => "Ready to check for updates".into(),
                    Status::Checking => "Checking GitHub…".into(),
                    Status::Current => "No newer release found".into(),
                    Status::Available(update) => format!("Version {} is available", update.version),
                    Status::Downloading => "Downloading and verifying…".into(),
                    Status::Restarting => "Installing update…".into(),
                    Status::AccessRequired => "GitHub access required".into(),
                    Status::TryLater => "GitHub is busy. Try again later.".into(),
                    Status::Unavailable => "Couldn’t check for updates".into(),
                    Status::Unsupported => "Updates are available for Linux and Windows x64".into(),
                };
                if let Some(error) = &self.updates.error {
                    ui.add(egui::Label::new(RichText::new("Update failed.").size(12.0).color(WARNING)).truncate())
                        .on_hover_text(error);
                } else if self.updates.status == Status::AccessRequired {
                    ui.hyperlink_to(RichText::new(status).size(12.0), releases_url())
                        .on_hover_text("View releases with your GitHub account. Automatic checks of a private repository use NOISETRIM_GITHUB_TOKEN.");
                } else {
                    ui.add(egui::Label::new(RichText::new(status).color(MUTED).size(12.0)).truncate());
                }
            }).response.rect;

            let footer_row = ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
                ui.allocate_ui_with_layout(
                    vec2(ui.available_width(), button_height),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        if ui.add_enabled(self.session.is_none(), Button::new("Refresh devices")).clicked() {
                            self.refresh_devices();
                        }
                        if ui.button("Reset processing").clicked() {
                            self.preferences.params = Params::default();
                        }
                    },
                ).response.rect
            }).inner;
            let divider_y = (check_row.bottom() + footer_row.top()) * 0.5;
            ui.painter().hline(ui.max_rect().x_range(), divider_y, Stroke::new(1.0, BORDER));
        });
    }
}

impl eframe::App for NoiseTrim {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.tray.update(ctx);
        self.update_audio(ctx);
        self.start_pending_session(ctx);
        self.updates.poll();
        if self.updates.status == Status::Restarting {
            self.tray.quit(ctx);
            return;
        }
        if self.preferences.automatic_update_checks
            && let Some(delay) = self.updates.time_until_check()
        {
            if delay.is_zero() {
                self.check_updates(ctx);
            } else {
                ctx.request_repaint_after(delay);
            }
        }
    }

    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        if self.tray.hidden() {
            return;
        }
        if self.fit_initial_window && ui.input(|input| input.focused) {
            self.fit_initial_window = false;
            // Some window managers enlarge a window when they first map it.
            let size = vec2(WINDOW_WIDTH, WINDOW_HEIGHT);
            if ui.available_width() > size.x || ui.available_height() > size.y {
                ui.ctx()
                    .send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
            }
        }
        let power_on = self.preferences.power_on;
        Frame::new()
            .fill(BG)
            .inner_margin(WINDOW_MARGIN)
            .show(ui, |ui| {
                ui.set_min_size(ui.available_size());
                self.body(ui);
            });
        if power_on != self.preferences.power_on
            && let Some(storage) = frame.storage_mut()
        {
            self.save(storage);
            storage.flush();
        }
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, SETTINGS_KEY, &self.preferences);
    }
}

fn card() -> Frame {
    Frame::new()
        .fill(CARD)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(12)
        .inner_margin(Margin::symmetric(13, 8))
}

fn mode_switch(ui: &mut Ui, current: Mode, can_route: bool, can_listen: bool) -> Option<Mode> {
    Frame::new()
        .fill(BG)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(18)
        .inner_margin(4)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                ui.spacing_mut().button_padding = vec2(4.0, 3.0);
                let mut next = None;
                for (mode, label, accent, available, help) in [
                    (
                        Mode::Off,
                        "Off",
                        BORDER,
                        true,
                        "Close microphone and playback streams.",
                    ),
                    (
                        Mode::On,
                        "On",
                        OUT,
                        can_route,
                        "Send cleaned audio to the selected output.",
                    ),
                    (
                        Mode::Test,
                        "Test",
                        LISTEN_COLOR,
                        can_listen,
                        "Play cleaned audio through the default output.",
                    ),
                ] {
                    let selected = mode == current;
                    let color = match (selected, mode) {
                        (true, Mode::On | Mode::Test) => BG,
                        _ => TEXT,
                    };
                    let button = Button::new(RichText::new(label).size(12.0).strong().color(color))
                        .min_size(vec2(46.0, 27.0))
                        .corner_radius(13)
                        .fill(if selected { accent } else { BG })
                        .stroke(Stroke::NONE);
                    let response = ui
                        .add_enabled(available || selected, button)
                        .on_hover_text(help);
                    response.widget_info(|| {
                        WidgetInfo::selected(
                            WidgetType::RadioButton,
                            available || selected,
                            selected,
                            label,
                        )
                    });
                    if response.has_focus() || response.hovered() && !selected {
                        ui.painter().rect_stroke(
                            response.rect,
                            13,
                            Stroke::new(1.0, IN),
                            StrokeKind::Inside,
                        );
                    }
                    if response.clicked() {
                        next = Some(mode);
                    }
                }
                next
            })
            .inner
        })
        .inner
}

fn gain_control(ui: &mut Ui, label: &str, gain: &mut i32) {
    let title = ui.label(RichText::new(label).size(12.0).color(MUTED));
    control_row(ui, |ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        let height = ui.spacing().interact_size.y;
        let button_size = vec2(30.0, height);
        let name = label.to_ascii_lowercase();
        if ui
            .add_enabled(*gain > MIN_GAIN_DB, Button::new("−").min_size(button_size))
            .on_hover_text(format!("Decrease {name} by 1 dB"))
            .clicked()
        {
            *gain -= 1;
        }
        editable(ui, |ui| {
            ui.add_sized(
                vec2(PARAMETER_VALUE_WIDTH, height),
                egui::DragValue::new(gain)
                    .range(MIN_GAIN_DB..=MAX_GAIN_DB)
                    .suffix(" dB")
                    .update_while_editing(false),
            )
            .labelled_by(title.id)
        });
        if ui
            .add_enabled(*gain < MAX_GAIN_DB, Button::new("+").min_size(button_size))
            .on_hover_text(format!("Increase {name} by 1 dB"))
            .clicked()
        {
            *gain += 1;
        }
    });
}

fn level_fraction(db: f32) -> f32 {
    ((db - DISPLAY_FLOOR_DBFS) / -DISPLAY_FLOOR_DBFS).clamp(0.0, 1.0)
}

fn level_meter(ui: &mut Ui, db: f32, running: bool, dropouts: Option<Dropouts>) {
    ui.horizontal(|ui| {
        ui.label(RichText::new("Output level").strong());
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(
                RichText::new(if !running {
                    "— dBFS".into()
                } else if db <= DISPLAY_FLOOR_DBFS {
                    "≤ −60 dBFS".into()
                } else {
                    format!("{:.0} dBFS", db.min(0.0))
                })
                .monospace()
                .size(12.0)
                .color(MUTED),
            );
        });
    });
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 11.0), Sense::hover());
    let segments = 40;
    let width = rect.width() / segments as f32;
    let ratio = if running { level_fraction(db) } else { 0.0 };
    for i in 0..segments {
        let x = rect.left() + width * i as f32;
        let segment = Rect::from_min_size(pos2(x, rect.top()), vec2(width - 2.0, rect.height()));
        let frac = (i + 1) as f32 / segments as f32;
        let color = if ratio < frac {
            GRID
        } else if frac >= 0.9 {
            WARNING
        } else {
            OUT
        };
        ui.painter().rect_filled(segment, 2, color);
    }
    response.on_hover_ui(|ui| {
        ui.label("Output level after gain. The display bottoms out at −60 dBFS.");
        if let Some(stats) = dropouts
            && (stats.underruns > 0 || stats.input_samples > 0 || stats.output_samples > 0)
        {
            ui.label(format!(
                "Audio dropouts {}  ·  Dropped samples {}",
                stats.underruns,
                u64::from(stats.input_samples) + u64::from(stats.output_samples),
            ));
        }
    });

    let (ticks, _) = ui.allocate_exact_size(vec2(rect.width(), 12.0), Sense::hover());
    for (db, label) in DBFS_TICKS {
        let fraction = level_fraction(db);
        let x = ticks.left() + fraction * ticks.width();
        let align = match fraction {
            0.0 => Align2::LEFT_CENTER,
            1.0 => Align2::RIGHT_CENTER,
            _ => Align2::CENTER_CENTER,
        };
        ui.painter().text(
            pos2(x, ticks.center().y),
            align,
            label,
            FontId::monospace(10.0),
            MUTED,
        );
    }
}

fn editable<R>(ui: &mut Ui, contents: impl FnOnce(&mut Ui) -> R) -> R {
    ui.scope(|ui| {
        let visuals = &mut ui.style_mut().visuals;
        visuals.extreme_bg_color = FIELD;
        visuals.widgets.inactive.weak_bg_fill = FIELD;
        for widget in [
            &mut visuals.widgets.hovered,
            &mut visuals.widgets.active,
            &mut visuals.widgets.open,
        ] {
            widget.weak_bg_fill = FIELD_HOVER;
            widget.bg_stroke = Stroke::new(1.0, IN);
        }
        contents(ui)
    })
    .inner
}

fn column_label(ui: &mut Ui, label: RichText, width: f32) -> Response {
    ui.allocate_ui_with_layout(
        vec2(width, ui.spacing().interact_size.y),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.set_min_width(width);
            ui.add(egui::Label::new(label).truncate())
        },
    )
    .inner
}

fn parameter_label(ui: &mut Ui, label: &str) -> Response {
    column_label(
        ui,
        RichText::new(label).size(12.0).color(MUTED),
        PARAMETER_LABEL_WIDTH,
    )
}

fn control_row<R>(ui: &mut Ui, contents: impl FnOnce(&mut Ui) -> R) -> R {
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), CONTROL_ROW_HEIGHT),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.spacing_mut().interact_size.y = CONTROL_ROW_HEIGHT;
            ui.spacing_mut().button_padding.y = 4.0;
            contents(ui)
        },
    )
    .inner
}

fn parameter_track_width(ui: &Ui) -> f32 {
    (ui.available_width() - PARAMETER_VALUE_WIDTH - ui.spacing().item_spacing.x).max(0.0)
}

fn slider(ui: &mut Ui, label: &str, control: egui::Slider<'_>) -> Response {
    control_row(ui, |ui| {
        let name = parameter_label(ui, label);
        let width = parameter_track_width(ui);
        editable(ui, |ui| {
            ui.spacing_mut().slider_width = width;
            ui.spacing_mut().interact_size.x = PARAMETER_VALUE_WIDTH;
            ui.visuals_mut().widgets.inactive.bg_fill = BORDER;
            ui.add(
                control
                    .trailing_fill(true)
                    .handle_shape(egui::style::HandleShape::Circle),
            )
            .labelled_by(name.id)
        })
    })
}

fn speech_hold(ui: &mut Ui, frames: &mut u32) {
    control_row(ui, |ui| {
        let label = parameter_label(ui, "Speech hold")
            .on_hover_text("How long the microphone stays open during a pause in speech.");
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let size = vec2(30.0, ui.spacing().interact_size.y);
            if ui
                .add_enabled(*frames < MAX_CLOSE_FRAMES, Button::new("+").min_size(size))
                .on_hover_text(format!("Increase speech hold by {FRAME_MS} ms"))
                .clicked()
            {
                *frames += 1;
            }
            let mut hold_ms = *frames * FRAME_MS;
            let changed = editable(ui, |ui| {
                ui.add_sized(
                    vec2(PARAMETER_VALUE_WIDTH, size.y),
                    egui::DragValue::new(&mut hold_ms)
                        .range(MIN_CLOSE_FRAMES * FRAME_MS..=MAX_CLOSE_FRAMES * FRAME_MS)
                        .speed(f64::from(FRAME_MS))
                        .suffix(" ms")
                        .update_while_editing(false),
                )
                .labelled_by(label.id)
            })
            .changed();
            if changed {
                *frames = (hold_ms + FRAME_MS / 2) / FRAME_MS;
            }
            if ui
                .add_enabled(*frames > MIN_CLOSE_FRAMES, Button::new("−").min_size(size))
                .on_hover_text(format!("Decrease speech hold by {FRAME_MS} ms"))
                .clicked()
            {
                *frames -= 1;
            }
        });
    });
}

fn speech_confidence(ui: &mut Ui, threshold: &mut f32, probability: Option<f32>) {
    control_row(ui, |ui| {
        let label = parameter_label(ui, "Speech threshold");
        let mut percent = (*threshold * 100.0).round() as u32;
        let threshold_range = 20..=85;
        let field_size = vec2(PARAMETER_VALUE_WIDTH, ui.spacing().interact_size.y);
        let width = parameter_track_width(ui);
        let response = ui
            .scope(|ui| {
                ui.spacing_mut().slider_width = width;
                // Use the slider's input and accessibility handling with a custom track.
                ui.set_opacity(0.0);
                ui.add(
                    egui::Slider::from_get_set(0.0..=100.0, |value| {
                        if let Some(value) = value {
                            percent = (value as u32)
                                .clamp(*threshold_range.start(), *threshold_range.end());
                        }
                        f64::from(percent)
                    })
                    .step_by(1.0)
                    .smart_aim(false)
                    .show_value(false)
                    .handle_shape(egui::style::HandleShape::Rect { aspect_ratio: 0.0 }),
                )
            })
            .inner
            .labelled_by(label.id)
            .on_hover_text("The gate opens after one speech frame. The closing threshold is 15 percentage points lower.");
        let field = editable(ui, |ui| {
            ui.add_sized(
                field_size,
                egui::DragValue::new(&mut percent)
                    .range(threshold_range)
                    .suffix("%"),
            )
            .labelled_by(label.id)
        });
        if response.changed() || field.changed() {
            *threshold = percent as f32 / 100.0;
        }
        let bar = Rect::from_center_size(response.rect.center(), vec2(response.rect.width(), 9.0));
        let confidence = probability.unwrap_or_default().clamp(0.0, 1.0);
        let color = if confidence >= *threshold { OUT } else { IN };
        ui.painter().rect_filled(bar, 3, GRID);
        if confidence > 0.0 {
            let fill = Rect::from_min_size(bar.min, vec2(bar.width() * confidence, bar.height()));
            ui.painter().rect_filled(fill, 3, color);
        }
        let marker = bar.left() + bar.width() * *threshold;
        let marker_color = if response.hovered() || response.has_focus() || field.has_focus() {
            OUT
        } else {
            TEXT
        };
        ui.painter().line_segment(
            [
                pos2(marker, bar.top() - 3.0),
                pos2(marker, bar.bottom() + 3.0),
            ],
            Stroke::new(2.0, marker_color),
        );
    });
}

fn on_off(ui: &mut Ui, label: &str, enabled: bool) -> Response {
    let (text, color) = if enabled { ("On", OUT) } else { ("Off", MUTED) };
    let response = ui.add(
        Button::selectable(enabled, RichText::new(text).color(color))
            .frame_when_inactive(true)
            .min_size(vec2(43.0, ui.spacing().interact_size.y))
            .corner_radius(12),
    );
    response.widget_info(|| {
        WidgetInfo::selected(WidgetType::Checkbox, ui.is_enabled(), enabled, label)
    });
    response
}

fn stage_header(
    ui: &mut Ui,
    title: &str,
    enabled: &mut bool,
    noise_mode: Option<&mut NoiseReductionMode>,
) {
    ui.allocate_ui_with_layout(
        vec2(ui.available_width(), STAGE_HEADER_HEIGHT),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.label(RichText::new(title).size(15.0).strong());
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().interact_size.y = STAGE_HEADER_HEIGHT;
                ui.spacing_mut().button_padding.y = 4.0;
                if on_off(ui, title, *enabled).clicked() {
                    *enabled = !*enabled;
                }
                if let Some(mode) = noise_mode {
                    let selected = match mode {
                        NoiseReductionMode::Performance => "Performance",
                        NoiseReductionMode::Quality => "Quality",
                    };
                    let response = egui::ComboBox::from_id_salt("noise-mode")
                        .width(120.0)
                        .truncate()
                        .selected_text(selected)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                mode,
                                NoiseReductionMode::Performance,
                                "Performance",
                            );
                            ui.selectable_value(mode, NoiseReductionMode::Quality, "Quality");
                        })
                        .response;
                    response.widget_info(|| {
                        WidgetInfo::labeled(
                            WidgetType::ComboBox,
                            ui.is_enabled(),
                            "Noise reduction mode",
                        )
                    });
                }
            });
        },
    );
}

fn stage(
    ui: &mut Ui,
    history: &VecDeque<Levels>,
    index: usize,
    fill_column: bool,
    header: impl FnOnce(&mut Ui),
    controls: impl FnOnce(&mut Ui),
) {
    card().show(ui, |ui| {
        if fill_column {
            ui.set_min_height(ui.available_height());
        }
        header(ui);
        graph(ui, history, index);
        controls(ui);
    });
}

fn graph(ui: &mut Ui, history: &VecDeque<Levels>, stage: usize) {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 80.0), Sense::hover());
    let plot = Rect::from_min_max(
        pos2(rect.left() + 31.0, rect.top() + 5.0),
        pos2(rect.right() - 4.0, rect.bottom() - 5.0),
    );
    let painter = ui.painter();
    painter.rect_filled(rect, 6, BG);
    for (db, label) in DBFS_TICKS {
        let y = plot.bottom() - level_fraction(db) * plot.height();
        painter.line_segment(
            [pos2(plot.left(), y), pos2(plot.right(), y)],
            Stroke::new(1.0, GRID),
        );
        painter.text(
            pos2(plot.left() - 5.0, y),
            Align2::RIGHT_CENTER,
            label,
            FontId::monospace(9.0),
            MUTED,
        );
    }
    for tick in 0..=6 {
        let x = plot.left() + tick as f32 * plot.width() / 6.0;
        painter.line_segment(
            [pos2(x, plot.top()), pos2(x, plot.bottom())],
            Stroke::new(1.0, GRID),
        );
    }
    let samples = history.len();
    if samples >= 2 {
        let mut input_area = egui::Mesh::default();
        input_area.reserve_vertices(2 * samples);
        input_area.reserve_triangles(2 * (samples - 1));
        let mut output_line = Vec::with_capacity(samples);
        let level_y = |db| plot.bottom() - level_fraction(db) * plot.height();
        for (i, level) in history.iter().enumerate() {
            let fraction = (HISTORY - samples + i) as f32 / (HISTORY - 1) as f32;
            let x = plot.left() + fraction * plot.width();
            let [input_db, output_db] = level.stages[stage];
            input_area.colored_vertex(pos2(x, level_y(input_db)), INPUT_FILL);
            input_area.colored_vertex(pos2(x, plot.bottom()), INPUT_FILL);
            output_line.push(pos2(x, level_y(output_db)));
        }
        // Join each pair of input samples and their baseline vertices with two triangles.
        for segment in 0..(samples - 1) as u32 {
            let top_left = 2 * segment;
            let bottom_left = top_left + 1;
            let top_right = top_left + 2;
            let bottom_right = top_left + 3;
            input_area.add_triangle(top_left, top_right, bottom_left);
            input_area.add_triangle(bottom_left, top_right, bottom_right);
        }
        painter.add(Shape::mesh(input_area));
        painter.add(Shape::line(
            output_line,
            Stroke::new(OUTPUT_LINE_WIDTH, OUT),
        ));
    }
    response.on_hover_text(
        "Stage input and output levels over the last six seconds, from −60 to 0 dBFS",
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_fractional_decibels_load_with_the_other_preferences() {
        #[derive(Default)]
        struct TestStorage(Option<String>);

        impl eframe::Storage for TestStorage {
            fn get_string(&self, _: &str) -> Option<String> {
                self.0.clone()
            }
            fn set_string(&mut self, _: &str, value: String) {
                self.0 = Some(value);
            }
            fn remove_string(&mut self, _: &str) {
                self.0 = None;
            }
            fn flush(&mut self) {}
        }

        let mut storage = TestStorage(Some(
            r#"(params:(output_gain_db:-4.6, attenuation:18.6, gate:false), automatic_update_checks:false, listeners:{"playback":"recorder"})"#.into(),
        ));
        let mut old: Preferences = eframe::get_value(&storage, SETTINGS_KEY).unwrap();
        assert_eq!(old.params.input_gain_db, 0);
        assert_eq!(old.params.noise_mode, NoiseReductionMode::Quality);
        assert_eq!(old.params.output_gain_db, -5);
        assert_eq!(old.params.attenuation, 19);
        assert!(!old.params.gate && !old.automatic_update_checks);
        assert!(!old.virtual_mic_listener);
        assert_eq!(
            old.listeners.get("playback").map(String::as_str),
            Some("recorder")
        );

        old.params.input_gain_db = -3;
        old.params.noise_mode = NoiseReductionMode::Performance;
        old.params.output_gain_db = 150;
        old.virtual_mic_listener = true;
        eframe::set_value(&mut storage, SETTINGS_KEY, &old);
        let current: Preferences = eframe::get_value(&storage, SETTINGS_KEY).unwrap();
        assert_eq!(current.params.input_gain_db, -3);
        assert_eq!(current.params.noise_mode, NoiseReductionMode::Performance);
        assert_eq!(current.params.attenuation, 19);
        assert!(current.virtual_mic_listener);
        let capped = Params {
            input_gain_db: -150,
            ..current.params
        }
        .sanitized();
        assert_eq!(capped.input_gain_db, -24);
        assert_eq!(capped.output_gain_db, 24);
    }

    #[test]
    fn levels_flatline_at_the_display_floor() {
        assert_eq!(level_fraction(FLOOR_DB), 0.0);
        assert_eq!(level_fraction(-60.0), 0.0);
        assert_eq!(level_fraction(-30.0), 0.5);
        assert_eq!(level_fraction(0.0), 1.0);
        assert_eq!(level_fraction(6.0), 1.0);
    }
}

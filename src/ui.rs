use crate::app::ComeBackPhoneApp;
use crate::config::AudioTransport;
use crate::control::ControlCmd;
use crate::protocol::{TCP_PORT_MAX, TCP_PORT_MIN};
use crate::state::{AppState, CallStatus, ConnStatus, KeypadMode};
use egui::Color32;

const COLOR_ERROR: Color32 = Color32::from_rgb(210, 70, 70);
const COLOR_OK: Color32 = Color32::from_rgb(60, 200, 90);
const COLOR_WARNING: Color32 = Color32::from_rgb(230, 150, 40);
const COLOR_INCOMING: Color32 = Color32::from_rgb(90, 160, 255);
const COLOR_RECORDING: Color32 = Color32::from_rgb(240, 60, 60);
const COLOR_CALL: Color32 = Color32::from_rgb(40, 160, 70);
const COLOR_HANGUP: Color32 = Color32::from_rgb(200, 45, 45);
const COLOR_ANSWER: Color32 = Color32::from_rgb(60, 130, 230);
const COLOR_DISABLED: Color32 = Color32::from_rgb(55, 60, 70);
const COLOR_MUTED: Color32 = Color32::from_rgb(200, 130, 30);

const STATUS_TITLE_SIZE: f32 = 20.0;
const STATUS_DETAIL_SIZE: f32 = 12.0;
const NUMBER_TEXT_SIZE: f32 = 24.0;
const KEYPAD_DIGIT_SIZE: f32 = 20.0;
const KEYPAD_LETTER_SIZE: f32 = 11.0;
const KEYPAD_BUTTON_HEIGHT: f32 = 56.0;
const KEYPAD_MIN_WIDTH: f32 = 64.0;
const PRIMARY_BUTTON_HEIGHT: f32 = 46.0;
const PRIMARY_BUTTON_TEXT_SIZE: f32 = 18.0;
const SECONDARY_BUTTON_HEIGHT: f32 = 40.0;
const VOLUME_MIN: f32 = 0.0;
const VOLUME_MAX: f32 = 2.0;
const NOISE_STRENGTH_MIN: f32 = 0.0;
const NOISE_STRENGTH_MAX: f32 = 1.0;
const LEVEL_BAR_WIDTH: f32 = 72.0;
const LEVEL_BAR_HEIGHT: f32 = 10.0;
const LEVEL_BAR_RADIUS: u8 = 5;
const COLOR_METER_TRACK: Color32 = Color32::from_rgb(36, 52, 71);
const COLOR_METER_MIC: Color32 = Color32::from_rgb(74, 222, 128);
const COLOR_METER_SPK: Color32 = Color32::from_rgb(56, 189, 248);
const KEYPAD_SPACING_X: f32 = 8.0;
const KEYPAD_SPACING_Y: f32 = 6.0;
const CONTENT_HORIZONTAL_MARGIN: f32 = 8.0;
const CONTENT_TOP_MARGIN: f32 = 8.0;
const CONTENT_BOTTOM_MARGIN: f32 = 8.0;
const CONTENT_MAX_WIDTH: f32 = 440.0;
const KEYPAD_BUTTON_RADIUS: u8 = 12;
const KEYPAD_DIGIT_Y_OFFSET: f32 = 10.0;
const KEYPAD_LETTER_Y_OFFSET: f32 = 14.0;
const COLOR_KEY: Color32 = Color32::from_rgb(52, 68, 87);
const COLOR_KEY_HOVER: Color32 = Color32::from_rgb(68, 86, 109);
const COLOR_KEY_DISABLED: Color32 = Color32::from_rgb(38, 50, 65);
const SETTINGS_FIELD_WIDTH_RATIO: f32 = 0.62;
const STATUS_PANEL_MARGIN: f32 = 10.0;
const NUMBER_FIELD_HINT: &str = "Number or SIP URI";
const LOG_FONT_SIZE: f32 = 12.0;
const LOG_MIN_HEIGHT: f32 = 80.0;
const LOG_HEADER_HEIGHT: f32 = 34.0;
const RECORDING_LABEL_SIZE: f32 = 14.0;

const COLOR_SECTION_BG: Color32 = Color32::from_rgb(30, 41, 59);
const COLOR_SECTION_BORDER: Color32 = Color32::from_rgb(53, 72, 95);
const COLOR_SECTION_BORDER_HOVER: Color32 = Color32::from_rgb(71, 96, 125);
const COLOR_SECTION_TEXT: Color32 = Color32::from_rgb(226, 232, 240);
const COLOR_SECTION_MUTED: Color32 = Color32::from_rgb(148, 163, 184);
const COLOR_LOG_BG: Color32 = Color32::from_rgb(11, 18, 32);
const SECTION_RADIUS: u8 = 12;
const SECTION_PADDING_X: i8 = 10;
const SECTION_PADDING_Y: i8 = 6;
const SECTION_HEADER_HEIGHT: f32 = 44.0;
const SECTION_TITLE_SIZE: f32 = 16.0;
const SECTION_CHEVRON_SIZE: f32 = 18.0;
const LOG_FRAME_PADDING: i8 = 10;

const KEYPAD_KEYS: [(&str, &str); 12] = [
    ("1", ""),
    ("2", "ABC"),
    ("3", "DEF"),
    ("4", "GHI"),
    ("5", "JKL"),
    ("6", "MNO"),
    ("7", "PQRS"),
    ("8", "TUV"),
    ("9", "WXYZ"),
    ("*", ""),
    ("0", "+"),
    ("#", ""),
];

fn format_duration(total_secs: u64) -> String {
    format!(
        "{:02}:{:02}:{:02}",
        total_secs / 3600,
        (total_secs / 60) % 60,
        total_secs % 60
    )
}

fn transport_label(st: &AppState) -> &'static str {
    match st.effective_audio_transport() {
        AudioTransport::Udp => "UDP audio",
        AudioTransport::Tcp => "TCP audio",
    }
}

fn status_lines(st: &AppState) -> (String, String, Color32, Color32) {
    use CallStatus as C;
    use ConnStatus as N;

    let endpoint = format!("{}:{}", st.config.server_host, st.config.tcp_port);
    let connection = match st.conn_status {
        N::Disconnected => (format!("Disconnected · {endpoint}"), Color32::GRAY),
        N::Connecting => (format!("Connecting · {endpoint}"), Color32::YELLOW),
        N::AuthFailed => (format!("Authentication failed · {endpoint}"), COLOR_ERROR),
        N::Connected => {
            let encryption = if st.config.ctrl_tcp_aead {
                " · encrypted"
            } else {
                ""
            };
            (
                format!(
                    "Connected · {endpoint} · {}{encryption}",
                    transport_label(st)
                ),
                COLOR_OK,
            )
        }
    };

    let duration = st.call_duration_secs().map(format_duration);

    let call = match &st.call_status {
        C::Ready => "Ready".to_string(),
        C::Outgoing => "Calling…".to_string(),
        C::Connecting => "Ringing…".to_string(),
        C::Incoming(who) if who.is_empty() => "Incoming call".to_string(),
        C::Incoming(who) => format!("Incoming from {who}"),
        C::Connected => match duration {
            Some(duration) => format!("In call · {duration}"),
            None => "In call".to_string(),
        },
        C::OnHold => match duration {
            Some(duration) => format!("On hold · {duration}"),
            None => "On hold".to_string(),
        },
        C::Ended => "Call ended".to_string(),
        C::Error(error) => format!("Error: {error}"),
    };

    let connection_color = match st.conn_status {
        N::Disconnected => Color32::GRAY,
        N::Connecting => Color32::YELLOW,
        N::AuthFailed => COLOR_ERROR,
        N::Connected => COLOR_OK,
    };
    let call_color = match &st.call_status {
        C::Ready | C::Ended => Color32::GRAY,
        C::Outgoing | C::Connecting => Color32::YELLOW,
        C::Incoming(_) => COLOR_INCOMING,
        C::Connected => COLOR_OK,
        C::OnHold => COLOR_WARNING,
        C::Error(_) => COLOR_ERROR,
    };

    (connection.0, call, connection_color, call_color)
}

fn level_meter(ui: &mut egui::Ui, fraction: f32, color: Color32) {
    let (rect, _response) = ui.allocate_exact_size(
        egui::vec2(LEVEL_BAR_WIDTH, LEVEL_BAR_HEIGHT),
        egui::Sense::hover(),
    );
    let painter = ui.painter_at(rect);
    painter.rect_filled(
        rect,
        egui::CornerRadius::same(LEVEL_BAR_RADIUS),
        COLOR_METER_TRACK,
    );
    let fill_width = rect.width() * fraction.clamp(0.0, 1.0);
    if fill_width > 0.0 {
        let fill_rect = egui::Rect::from_min_size(
            rect.min,
            egui::vec2(fill_width, rect.height()),
        );
        painter.rect_filled(
            fill_rect,
            egui::CornerRadius::same(LEVEL_BAR_RADIUS),
            color,
        );
    }
}

fn section_header(
    ui: &mut egui::Ui,
    title: &str,
    open: bool,
    add_trailing: impl FnOnce(&mut egui::Ui),
) -> bool {
    let full_width = ui.available_width();
    let inner_width = (full_width - 2.0 * SECTION_PADDING_X as f32).max(0.0);
    let frame = egui::Frame::new()
        .fill(COLOR_SECTION_BG)
        .stroke(egui::Stroke::new(1.0, COLOR_SECTION_BORDER))
        .corner_radius(egui::CornerRadius::same(SECTION_RADIUS))
        .inner_margin(egui::Margin::symmetric(
            SECTION_PADDING_X,
            SECTION_PADDING_Y,
        ))
        .show(ui, |ui| {
            ui.set_width(inner_width);
            ui.set_height((SECTION_HEADER_HEIGHT - 2.0 * SECTION_PADDING_Y as f32).max(0.0));
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new(title)
                        .size(SECTION_TITLE_SIZE)
                        .strong()
                        .color(COLOR_SECTION_TEXT),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let chevron = if open { "▾" } else { "▸" };
                    ui.label(
                        egui::RichText::new(chevron)
                            .size(SECTION_CHEVRON_SIZE)
                            .color(COLOR_SECTION_MUTED),
                    );
                    // Right-to-left layout: add trailing items from
                    // right to left so they read naturally on screen.
                    add_trailing(ui);
                });
            });
        });
    let response = frame
        .response
        .interact(egui::Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    if response.hovered() {
        ui.painter().rect_stroke(
            frame.response.rect,
            egui::CornerRadius::same(SECTION_RADIUS),
            egui::Stroke::new(1.0, COLOR_SECTION_BORDER_HOVER),
            egui::StrokeKind::Inside,
        );
    }
    response.clicked()
}

fn section_body<R>(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let full_width = ui.available_width();
    let inner_width = (full_width - 2.0 * SECTION_PADDING_X as f32).max(0.0);
    egui::Frame::new()
        .fill(COLOR_SECTION_BG)
        .stroke(egui::Stroke::new(1.0, COLOR_SECTION_BORDER))
        .corner_radius(egui::CornerRadius::same(SECTION_RADIUS))
        .inner_margin(egui::Margin::symmetric(
            SECTION_PADDING_X,
            SECTION_PADDING_Y,
        ))
        .show(ui, |ui| {
            ui.set_width(inner_width);
            ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                ui.set_width(ui.available_width());
                add_contents(ui)
            })
            .inner
        })
        .inner
}

fn keypad_key(
    ui: &mut egui::Ui,
    digit: &str,
    letters: &str,
    enabled: bool,
    width: f32,
) -> bool {
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(width, KEYPAD_BUTTON_HEIGHT),
        egui::Sense::click(),
    );
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::accesskit::Role::Button, enabled, digit)
    });
    let fill = if !enabled || response.is_pointer_button_down_on() {
        COLOR_KEY_DISABLED
    } else if response.hovered() {
        COLOR_KEY_HOVER
    } else {
        COLOR_KEY
    };
    let painter = ui.painter_at(rect);
    painter.rect_filled(
        rect,
        egui::CornerRadius::same(KEYPAD_BUTTON_RADIUS),
        fill,
    );
    if enabled && response.hovered() {
        painter.rect_stroke(
            rect,
            egui::CornerRadius::same(KEYPAD_BUTTON_RADIUS),
            egui::Stroke::new(1.5, Color32::from_rgb(100, 116, 139)),
            egui::StrokeKind::Inside,
        );
    }

    let center = rect.center();
    let digit_color = if enabled {
        Color32::WHITE
    } else {
        Color32::GRAY
    };
    let digit_y = if letters.is_empty() {
        center.y
    } else {
        center.y - KEYPAD_DIGIT_Y_OFFSET
    };
    painter.text(
        egui::pos2(center.x, digit_y),
        egui::Align2::CENTER_CENTER,
        digit,
        egui::FontId::proportional(KEYPAD_DIGIT_SIZE),
        digit_color,
    );
    if !letters.is_empty() {
        painter.text(
            egui::pos2(center.x, center.y + KEYPAD_LETTER_Y_OFFSET),
            egui::Align2::CENTER_CENTER,
            letters,
            egui::FontId::proportional(KEYPAD_LETTER_SIZE),
            Color32::GRAY,
        );
    }
    enabled && response.clicked()
}

fn noise_level_label(strength: f32) -> &'static str {
    match strength.clamp(0.0, 1.0) {
        s if s < 0.2 => "Low",
        s if s < 0.45 => "Moderate",
        s if s < 0.75 => "High",
        _ => "Very high",
    }
}

fn should_auto_open_connection_section(previous: Option<ConnStatus>, current: ConnStatus) -> bool {
    match current {
        ConnStatus::AuthFailed => previous != Some(ConnStatus::AuthFailed),
        ConnStatus::Disconnected => previous == Some(ConnStatus::Connecting),
        ConnStatus::Connecting | ConnStatus::Connected => false,
    }
}

pub fn draw(app: &mut ComeBackPhoneApp, ui: &mut egui::Ui) {
    let mut toggle_record = false;
    let mut persist_requested = false;
    let mut refresh_devices = false;
    let mut reset_draft = false;
    let mut persist_snapshot = None;
    let number_focused = std::cell::Cell::new(false);
    let mut other_text_focused = false;
    let record_start_pending = app.record_start_pending();
    let record_stop_pending = app.record_stop_pending();
    let device_refresh_pending = app.device_refresh_pending();
    let recording_elapsed_text = app
        .recording_elapsed()
        .map(|duration| format_duration(duration.as_secs()))
        .unwrap_or_else(|| "00:00:00".to_string());

    {
        let mut st = app.rt.block_on(app.state.lock());
        let ctx = ui.ctx().clone();

        if app.settings_draft.is_none() {
            app.settings_draft = Some(crate::app::SettingsDraft::from_state(&st));
        }
        let settings_draft = app.settings_draft.as_ref().unwrap().clone();
        let settings_dirty = settings_draft != crate::app::SettingsDraft::from_state(&st);
        let audio_running = st.audio_running || app.audio_handles.is_some() || app.audio_start_pending();

        let previous_conn_status = app.last_conn_status.replace(st.conn_status);
        if should_auto_open_connection_section(previous_conn_status, st.conn_status) {
            app.connection_section_open = true;
        }

        let (connection_line, call_line, connection_color, call_color) = status_lines(&st);
        let available_width = ui.available_width();
        let content_width = (available_width - CONTENT_HORIZONTAL_MARGIN * 2.0)
            .clamp(0.0, CONTENT_MAX_WIDTH);
        let status_width = content_width;
        ui.vertical_centered(|ui| {
            ui.set_width(content_width);
            ui.add_space(CONTENT_TOP_MARGIN);
        egui::Frame::group(ui.style())
            .fill(connection_color.gamma_multiply(0.18))
            .stroke(egui::Stroke::new(1.0, connection_color.gamma_multiply(0.7)))
            .inner_margin(egui::Margin::same(10))
            .show(ui, |ui| {
                ui.set_min_width((status_width - STATUS_PANEL_MARGIN * 2.0).max(0.0));
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new("●")
                            .color(connection_color)
                            .size(STATUS_TITLE_SIZE),
                    );
                    ui.vertical(|ui| {
                        ui.label(
                            egui::RichText::new(connection_line)
                                .color(connection_color)
                                .size(STATUS_TITLE_SIZE)
                                .strong(),
                        );
                        ui.label(
                            egui::RichText::new(call_line)
                                .color(call_color)
                                .size(STATUS_DETAIL_SIZE),
                        );
                    });
                    if app.recording || record_start_pending {
                        ui.with_layout(
                            egui::Layout::right_to_left(egui::Align::Center),
                            |ui| {
                                let elapsed = &recording_elapsed_text;
                                ui.label(
                                    egui::RichText::new(format!("● REC {elapsed}"))
                                        .color(COLOR_RECORDING)
                                        .strong(),
                                );
                            },
                        );
                    }
                });
            });

        ui.separator();

        let viewport_width = content_width;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_width(viewport_width);
        // --- Number / incoming caller -------------------------------------
        let mode = st.keypad_mode();
        let editable = mode == KeypadMode::Dial;
        let mut number_display = match &st.call_status {
            CallStatus::Incoming(who) if !who.is_empty() => who.clone(),
            _ => st.number_input.clone(),
        };
        let number_response = egui::Frame::group(ui.style())
            .fill(Color32::from_rgb(15, 23, 42))
            .inner_margin(egui::Margin::same(6))
            .show(ui, |ui| {
                ui.set_min_width(
                    (viewport_width - CONTENT_HORIZONTAL_MARGIN * 2.0).max(0.0),
                );
                ui.add_enabled(
                    editable,
                    egui::TextEdit::singleline(&mut number_display)
                        .desired_width(
                            (viewport_width - CONTENT_HORIZONTAL_MARGIN * 2.0).max(0.0),
                        )
                        .hint_text(NUMBER_FIELD_HINT)
                        .background_color(Color32::from_rgb(15, 23, 42))
                        .font(egui::FontId::proportional(NUMBER_TEXT_SIZE)),
                )
            })
            .inner;
        number_focused.set(number_response.has_focus());
        if editable {
            st.number_input = number_display.clone();
        }

        if editable {
            ui.horizontal(|ui| {
                if ui.button("Clear").clicked() {
                    st.number_input.clear();
                }
                if ui.button("Backspace").clicked() {
                    st.number_input.pop();
                }
            });
        }

        // --- Keypad ---------------------------------------------------------
        // `viewport_width` is already the inset content column, so row
        // widths must not subtract CONTENT_HORIZONTAL_MARGIN again.
        let key_width = ((viewport_width - KEYPAD_SPACING_X * 2.0) / 3.0)
            .max(KEYPAD_MIN_WIDTH);
        egui::Grid::new("keypad")
            .num_columns(3)
            .spacing([KEYPAD_SPACING_X, KEYPAD_SPACING_Y])
            .show(ui, |ui| {
                for (index, (digit, letters)) in KEYPAD_KEYS.iter().enumerate() {
                    let clicked = keypad_key(
                        ui,
                        digit,
                        letters,
                        mode != KeypadMode::Disabled,
                        key_width,
                    );
                    if clicked {
                        match mode {
                            KeypadMode::Dial => st.number_input.push_str(digit),
                            KeypadMode::Dtmf => {
                                let _ = app
                                    .cmd_tx
                                    .send(ControlCmd::SendDtmf((*digit).to_string()));
                                st.log(format!("DTMF: {digit}"));
                            }
                            KeypadMode::Disabled => {}
                        }
                    }
                    if index % 3 == 2 {
                        ui.end_row();
                    }
                }
            });

        ui.separator();

        // --- Primary call controls ---------------------------------------
        let can_call = st.can_dial(&number_display);
        let can_hangup = st.can_hangup();
        let is_incoming = st.is_incoming_call();
        let is_on_hold = st.is_on_hold();
        let button_spacing = ui.spacing().item_spacing.x;
        let btn_w = (viewport_width - button_spacing) / 2.0;

        ui.horizontal(|ui| {
            if is_incoming {
                let answer = egui::Button::new(
                    egui::RichText::new("Answer")
                        .size(PRIMARY_BUTTON_TEXT_SIZE)
                        .strong()
                        .color(Color32::WHITE),
                )
                .fill(COLOR_ANSWER)
                .min_size([btn_w, PRIMARY_BUTTON_HEIGHT].into());
                if ui.add_enabled(st.can_answer(), answer).clicked() {
                    let _ = app.cmd_tx.send(ControlCmd::Answer);
                }

                let decline = egui::Button::new(
                    egui::RichText::new("Decline")
                        .size(PRIMARY_BUTTON_TEXT_SIZE)
                        .strong()
                        .color(Color32::WHITE),
                )
                .fill(COLOR_HANGUP)
                .min_size([btn_w, PRIMARY_BUTTON_HEIGHT].into());
                if ui.add_enabled(st.can_hangup(), decline).clicked() {
                    let _ = app.cmd_tx.send(ControlCmd::Hangup);
                    st.log("declined incoming call");
                }
            } else {
                let call_fill = if can_call { COLOR_CALL } else { COLOR_DISABLED };
                let call_button = egui::Button::new(
                    egui::RichText::new("Call")
                        .size(PRIMARY_BUTTON_TEXT_SIZE)
                        .strong()
                        .color(Color32::WHITE),
                )
                .fill(call_fill)
                .min_size([btn_w, PRIMARY_BUTTON_HEIGHT].into());
                if ui.add_enabled(can_call, call_button).clicked() {
                    let number = st.number_input.clone();
                    let _ = app.cmd_tx.send(ControlCmd::Dial(number));
                    st.call_status = CallStatus::Outgoing;
                }

                let hang_fill = if can_hangup { COLOR_HANGUP } else { COLOR_DISABLED };
                let hang_button = egui::Button::new(
                    egui::RichText::new("Hang up")
                        .size(PRIMARY_BUTTON_TEXT_SIZE)
                        .strong()
                        .color(Color32::WHITE),
                )
                .fill(hang_fill)
                .min_size([btn_w, PRIMARY_BUTTON_HEIGHT].into());
                if ui.add_enabled(can_hangup, hang_button).clicked() {
                    let _ = app.cmd_tx.send(ControlCmd::Hangup);
                }
            }
        });

        ui.add_space(4.0);

        // --- Secondary call controls --------------------------------------
        let muted = st.mute.load(std::sync::atomic::Ordering::Relaxed);
        let secondary_btn_w =
            (viewport_width - button_spacing * 2.0) / 3.0;
        ui.horizontal(|ui| {
            if is_on_hold {
                if ui
                    .add_enabled(
                        st.can_resume(),
                        egui::Button::new("Resume")
                            .fill(COLOR_OK)
                            .min_size([
                                secondary_btn_w,
                                SECONDARY_BUTTON_HEIGHT,
                            ].into()),
                    )
                    .clicked()
                {
                    let _ = app.cmd_tx.send(ControlCmd::Resume);
                    st.call_status = CallStatus::Connected;
                }
            } else if ui
                .add_enabled(
                    st.can_hold(),
                    egui::Button::new("Hold").min_size([
                        secondary_btn_w,
                        SECONDARY_BUTTON_HEIGHT,
                    ].into()),
                )
                .clicked()
            {
                let _ = app.cmd_tx.send(ControlCmd::Hold);
                st.call_status = CallStatus::OnHold;
            }

            let mute_label = if muted { "Unmute" } else { "Mute" };
            let mute_fill = if muted { COLOR_MUTED } else { COLOR_KEY };
            let mute_button = egui::Button::new(mute_label)
                .fill(mute_fill)
                .min_size([secondary_btn_w, SECONDARY_BUTTON_HEIGHT].into());
            if ui.add_enabled(audio_running, mute_button).clicked() {
                let muted = !muted;
                st.mute.store(muted, std::sync::atomic::Ordering::Relaxed);
                st.config.mute = muted;
                persist_requested = true;
            }

            let record_label = if record_stop_pending {
                "Stopping…"
            } else if record_start_pending {
                "Starting…"
            } else if app.recording {
                "Stop Rec"
            } else {
                "Record"
            };
            let record_fill = if app.recording { COLOR_HANGUP } else { COLOR_KEY };
            let record_button = egui::Button::new(record_label)
                .fill(record_fill)
                .min_size([secondary_btn_w, SECONDARY_BUTTON_HEIGHT].into());
            let record_enabled = audio_running
                && !is_incoming
                && !record_start_pending
                && !record_stop_pending;
            if ui.add_enabled(record_enabled, record_button).clicked() {
                toggle_record = true;
            }
        });

        if let Some(label) = &app.last_rec_dir
            && (app.recording || record_start_pending)
        {
            ui.scope(|ui| {
                ui.spacing_mut().scroll.floating = false;
                egui::ScrollArea::horizontal()
                    .id_salt("recording_path")
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Min), |ui| {
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(format!("Recording: {label}"))
                                        .font(egui::FontId::monospace(RECORDING_LABEL_SIZE))
                                        .color(Color32::LIGHT_GRAY),
                                )
                                .wrap_mode(egui::TextWrapMode::Extend),
                            );
                        });
                    });
            });
        }

        ui.separator();

        // --- Audio ----------------------------------------------------------
        if section_header(ui, "Audio", app.audio_section_open, |ui| {
            level_meter(ui, st.spk_level, COLOR_METER_SPK);
            ui.label("Spk:");
            level_meter(ui, st.mic_level, COLOR_METER_MIC);
            ui.label("Mic:");
        }) {
            app.audio_section_open = !app.audio_section_open;
        }

        // Volume sliders stay available even when DSP details are collapsed.
        ui.horizontal(|ui| {
            ui.label("Mic volume:");
            if ui
                .add(
                    egui::Slider::new(&mut st.config.mic_volume, VOLUME_MIN..=VOLUME_MAX)
                        .show_value(true),
                )
                .changed()
            {
                app.audio_controls.set_mic_volume(st.config.mic_volume);
                persist_requested = true;
            }
        });
        ui.horizontal(|ui| {
            ui.label("Speaker volume:");
            if ui
                .add(
                    egui::Slider::new(&mut st.config.spk_volume, VOLUME_MIN..=VOLUME_MAX)
                        .show_value(true),
                )
                .changed()
            {
                app.audio_controls.set_spk_volume(st.config.spk_volume);
                persist_requested = true;
            }
        });

        if app.audio_section_open {
            section_body(ui, |ui| {
                ui.horizontal(|ui| {
                    if ui
                        .checkbox(&mut st.config.noise_cancel, "Noise cancel")
                        .changed()
                    {
                        app.audio_controls.set_noise_cancel(st.config.noise_cancel);
                        persist_requested = true;
                    }
                    ui.add_enabled_ui(st.config.noise_cancel, |ui| {
                        if ui
                            .add(
                                egui::Slider::new(
                                    &mut st.config.noise_strength,
                                    NOISE_STRENGTH_MIN..=NOISE_STRENGTH_MAX,
                                )
                                .show_value(false),
                            )
                            .changed()
                        {
                            app.audio_controls.set_noise_strength(st.config.noise_strength);
                            persist_requested = true;
                        }
                        ui.label(format!(
                            "{} ({:.0}%)",
                            noise_level_label(st.config.noise_strength),
                            st.config.noise_strength * 100.0
                        ));
                    });
                });
                ui.horizontal(|ui| {
                    if ui
                        .checkbox(&mut st.config.echo_cancel, "Echo cancel")
                        .changed()
                    {
                        app.audio_controls.set_echo_cancel(st.config.echo_cancel);
                        persist_requested = true;
                    }
                    if ui
                        .checkbox(&mut st.config.agc, "AGC")
                        .on_hover_text("Automatic gain control (WebRTC AGC2)")
                        .changed()
                    {
                        app.audio_controls.set_agc(st.config.agc);
                        persist_requested = true;
                    }
                    if ui
                        .checkbox(&mut st.config.silence_gate, "Silence gate")
                        .on_hover_text("Suppress background noise between words (WebRTC VAD)")
                        .changed()
                    {
                        app.audio_controls.set_silence_gate(st.config.silence_gate);
                        persist_requested = true;
                    }
                });
            });
        }

        // --- Connection & settings -----------------------------------------
        let mut show_password = app.show_password;
        let mut draft_owner = app
            .settings_draft
            .take()
            .unwrap_or_else(|| crate::app::SettingsDraft::from_state(&st));
        if section_header(
            ui,
            "Connection & settings",
            app.connection_section_open,
            |_| {},
        ) {
            app.connection_section_open = !app.connection_section_open;
        }
        if app.connection_section_open {
            section_body(ui, |ui| {
                let draft = &mut draft_owner;

                ui.horizontal(|ui| {
                    ui.label("Host:");
                    let response = ui.add(
                        egui::TextEdit::singleline(&mut draft.server_host)
                            .desired_width(
                                (viewport_width * SETTINGS_FIELD_WIDTH_RATIO).max(120.0),
                            ),
                    );
                    other_text_focused |= response.has_focus();
                });
                ui.horizontal(|ui| {
                    ui.label("TCP port:");
                    let response = ui.add(
                        egui::DragValue::new(&mut draft.tcp_port)
                            .range(TCP_PORT_MIN..=TCP_PORT_MAX),
                    );
                    other_text_focused |= response.has_focus();
                });
                ui.horizontal(|ui| {
                    ui.label("Audio transport:");
                    egui::ComboBox::from_id_salt("audio_transport")
                        .selected_text(match draft.audio_transport {
                            AudioTransport::Udp => "UDP (default)",
                            AudioTransport::Tcp => "TCP",
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut draft.audio_transport,
                                AudioTransport::Udp,
                                "UDP (default)",
                            );
                            ui.selectable_value(
                                &mut draft.audio_transport,
                                AudioTransport::Tcp,
                                "TCP (needs server netaudio_tcp_port)",
                            );
                        });
                });
                ui.horizontal(|ui| {
                    ui.label("Password:");
                    let response = ui.add(
                        egui::TextEdit::singleline(&mut draft.password)
                            .desired_width(
                                (viewport_width * SETTINGS_FIELD_WIDTH_RATIO).max(120.0),
                            )
                            .password(!show_password),
                    );
                    other_text_focused |= response.has_focus();
                    ui.checkbox(&mut show_password, "Show");
                });
                ui.checkbox(&mut draft.auto_connect, "Auto-connect on startup");
                ui.checkbox(
                    &mut draft.ctrl_tcp_aead,
                    "Encrypt control channel (ctrl_tcp_aead)",
                )
                .on_hover_text("Must match the server's ctrl_tcp_aead setting");
                ui.checkbox(
                    &mut draft.record_mix,
                    "Mix speaker + mic into one recording file",
                );
                ui.checkbox(
                    &mut draft.stop_record_on_hangup,
                    "Stop recording on hangup",
                );

                ui.add_enabled_ui(!audio_running, |ui| {
                    let mic_label = draft
                        .mic_device
                        .clone()
                        .or_else(|| app.cached_mics.first().map(|d| d.name.clone()))
                        .unwrap_or_else(|| "default".to_string());
                    egui::ComboBox::from_label("Microphone")
                        .selected_text(mic_label)
                        .show_ui(ui, |ui| {
                            for device in &app.cached_mics {
                                ui.selectable_value(
                                    &mut draft.mic_device,
                                    Some(device.name.clone()),
                                    &device.name,
                                );
                            }
                        });

                    let spk_label = draft
                        .spk_device
                        .clone()
                        .or_else(|| app.cached_spks.first().map(|d| d.name.clone()))
                        .unwrap_or_else(|| "default".to_string());
                    egui::ComboBox::from_label("Speaker")
                        .selected_text(spk_label)
                        .show_ui(ui, |ui| {
                            for device in &app.cached_spks {
                                ui.selectable_value(
                                    &mut draft.spk_device,
                                    Some(device.name.clone()),
                                    &device.name,
                                );
                            }
                        });
                });
                if audio_running {
                    ui.small("Audio device changes apply after reconnecting.");
                }
                if ui
                    .add_enabled(!device_refresh_pending, egui::Button::new("Refresh audio devices"))
                    .clicked()
                {
                    refresh_devices = true;
                }

                if settings_dirty {
                    ui.label("Unsaved connection settings");
                }

                ui.horizontal(|ui| {
                    if ui.add_enabled(settings_dirty, egui::Button::new("Save settings")).clicked() {
                        draft.apply_to(&mut st.config);
                        st.password = draft.password.clone();
                        persist_requested = true;
                    }
                    if ui.add_enabled(settings_dirty, egui::Button::new("Cancel")).clicked() {
                        reset_draft = true;
                    }
                    let can_connect = !settings_dirty
                        && matches!(
                            st.conn_status,
                            ConnStatus::Disconnected | ConnStatus::AuthFailed
                        );
                    if ui
                        .add_enabled(can_connect, egui::Button::new("Connect"))
                        .on_disabled_hover_text("Save settings first or already connected")
                        .clicked()
                    {
                        let _ = app.cmd_tx.send(ControlCmd::Connect);
                    }
                    let can_disconnect = matches!(
                        st.conn_status,
                        ConnStatus::Connected | ConnStatus::Connecting
                    );
                    if ui
                        .add_enabled(can_disconnect, egui::Button::new("Disconnect"))
                        .clicked()
                    {
                        let _ = app.cmd_tx.send(ControlCmd::Disconnect);
                    }
                });
            });
        }
        app.show_password = show_password;
        if reset_draft {
            app.settings_draft = None;
        } else {
            app.settings_draft = Some(draft_owner);
        }

        ui.separator();

        // --- Logs ------------------------------------------------------------
        let logs_width = ui.available_width();
        let logs_inner_width = (logs_width - 2.0 * LOG_FRAME_PADDING as f32).max(0.0);
        egui::Frame::new()
            .fill(COLOR_LOG_BG)
            .stroke(egui::Stroke::new(1.0, COLOR_SECTION_BORDER))
            .corner_radius(egui::CornerRadius::same(SECTION_RADIUS))
            .inner_margin(egui::Margin::same(LOG_FRAME_PADDING))
            .show(ui, |ui| {
                ui.set_width(logs_inner_width);
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new("Logs")
                            .size(SECTION_TITLE_SIZE)
                            .strong()
                            .color(COLOR_SECTION_TEXT),
                    );
                    ui.with_layout(
                        egui::Layout::right_to_left(egui::Align::Center),
                        |ui| {
                            if ui.button("Clear").clicked() {
                                st.logs.clear();
                            }
                            if ui.button("Copy").clicked() {
                                ctx.copy_text(st.logs.join("\n"));
                            }
                        },
                    );
                });
                let log_height =
                    (ui.available_height() - LOG_HEADER_HEIGHT).max(LOG_MIN_HEIGHT);
                egui::ScrollArea::vertical()
                    .auto_shrink([false, true])
                    .max_height(log_height)
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        ui.set_min_height(LOG_MIN_HEIGHT);
                        ui.with_layout(
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                ui.set_width(ui.available_width());
                                for line in &st.logs {
                                    ui.label(
                                        egui::RichText::new(line)
                                            .font(egui::FontId::monospace(LOG_FONT_SIZE))
                                            .size(LOG_FONT_SIZE),
                                    );
                                }
                            },
                        );
                    });
            });

        ui.add_space(CONTENT_BOTTOM_MARGIN);

        // Keyboard shortcuts are scoped to the number field / non-text UI.
        let (enter, escape) = ctx.input(|input| {
            (
                input.key_pressed(egui::Key::Enter),
                input.key_pressed(egui::Key::Escape),
            )
        });
        if number_focused.get() && enter && can_call {
            let number = st.number_input.clone();
            let _ = app.cmd_tx.send(ControlCmd::Dial(number));
            st.call_status = CallStatus::Outgoing;
        } else if escape && can_hangup && !number_focused.get() && !other_text_focused {
            let _ = app.cmd_tx.send(ControlCmd::Hangup);
        }

            });
        });

        if persist_requested {
            persist_snapshot = Some((st.config.clone(), st.password.clone()));
        }
    }

    if let Some((config, password)) = persist_snapshot {
        app.request_persist(config, password);
    }
    if reset_draft {
        app.settings_draft = None;
    }
    if refresh_devices {
        app.request_device_refresh();
    }
    if toggle_record {
        app.request_record_toggle();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duration_uses_hours() {
        assert_eq!(format_duration(0), "00:00:00");
        assert_eq!(format_duration(65), "00:01:05");
        assert_eq!(format_duration(3661), "01:01:01");
    }

    #[test]
    fn status_separates_connection_and_call() {
        let mut st = AppState::new(crate::config::AppConfig::default());
        st.config.server_host = "fritz.box".to_string();
        st.conn_status = ConnStatus::Connected;
        st.call_status = CallStatus::Incoming("**612".to_string());
        let (connection, call, connection_color, call_color) = status_lines(&st);
        assert!(connection.contains("fritz.box:4444"));
        assert!(connection.contains("UDP audio"));
        assert_eq!(call, "Incoming from **612");
        assert_eq!(connection_color, COLOR_OK);
        assert_eq!(call_color, COLOR_INCOMING);
    }

    #[test]
    fn connection_section_opens_only_after_a_failure_transition() {
        use ConnStatus::{AuthFailed, Connected, Connecting, Disconnected};

        assert!(!should_auto_open_connection_section(None, Disconnected));
        assert!(!should_auto_open_connection_section(
            Some(Connected),
            Disconnected
        ));
        assert!(should_auto_open_connection_section(
            Some(Connecting),
            Disconnected
        ));
        assert!(should_auto_open_connection_section(None, AuthFailed));
        assert!(!should_auto_open_connection_section(
            Some(AuthFailed),
            AuthFailed
        ));
        assert!(should_auto_open_connection_section(
            Some(Connecting),
            AuthFailed
        ));
    }

    #[test]
    fn connection_stays_green_after_call_ends() {
        let mut st = AppState::new(crate::config::AppConfig::default());
        st.conn_status = ConnStatus::Connected;
        st.call_status = CallStatus::Ended;
        let (_, _, connection_color, call_color) = status_lines(&st);
        assert_eq!(connection_color, COLOR_OK);
        assert_eq!(call_color, Color32::GRAY);

        st.call_status = CallStatus::Error("boom".to_string());
        let (_, _, connection_color, call_color) = status_lines(&st);
        assert_eq!(connection_color, COLOR_OK);
        assert_eq!(call_color, COLOR_ERROR);
    }
}

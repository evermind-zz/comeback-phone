use crate::app::ComeBackPhoneApp;
use crate::control::ControlCmd;
use crate::state::{AppState, CallStatus, ConnStatus};
use egui::Color32;

/// Compute the human-readable status banner text and its color.
fn status_banner(st: &AppState) -> (String, Color32) {
    use CallStatus as C;
    use ConnStatus as N;
    match (&st.conn_status, &st.call_status) {
        (N::Disconnected, _) => ("Disconnected".into(), Color32::from_rgb(210, 70, 70)),
        (N::Connecting, _) => ("Connecting…".into(), Color32::YELLOW),
        (N::AuthFailed, _) => ("Authentication failed".into(), Color32::from_rgb(210, 70, 70)),
        (N::Connected, C::Ready) => ("Registered · Ready".into(), Color32::GREEN),
        (N::Connected, C::Outgoing) => ("Calling…".into(), Color32::YELLOW),
        (N::Connected, C::Connecting) => ("Ringing…".into(), Color32::YELLOW),
        (N::Connected, C::Incoming(who)) => {
            if who.is_empty() {
                ("Incoming call".into(), Color32::from_rgb(90, 160, 255))
            } else {
                (format!("Incoming: {}", who), Color32::from_rgb(90, 160, 255))
            }
        }
        (N::Connected, C::Connected) => {
            let secs = st.call_start.map(|s| s.elapsed().as_secs()).unwrap_or(0);
            (
                format!("● IN CALL   {:02}:{:02}", secs / 60, secs % 60),
                Color32::from_rgb(60, 200, 90),
            )
        }
        (N::Connected, C::OnHold) => ("On hold".into(), Color32::from_rgb(230, 150, 40)),
        (N::Connected, C::Ended) => ("Call ended".into(), Color32::GRAY),
        (N::Connected, C::Error(e)) => (format!("Error: {}", e), Color32::from_rgb(210, 70, 70)),
    }
}

pub fn draw(app: &mut ComeBackPhoneApp, ui: &mut egui::Ui) {
    let mut toggle_record = false;
    {
        let mut st = app.rt.block_on(app.state.lock());
        let ctx = ui.ctx().clone();

        ui.heading("ComeBack Phone");

        // --- Status information line -----------------------------------------
        let (text, color) = status_banner(&st);
        let in_call = st.in_call();
        let size = if in_call { 26.0 } else { 20.0 };
        egui::Frame::group(ui.style())
            .fill(color.gamma_multiply(0.18))
            .inner_margin(egui::Margin::same(10))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(text).color(color).size(size).strong());
                    if app.recording {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(
                                egui::RichText::new("● REC")
                                    .color(Color32::from_rgb(240, 60, 60))
                                    .strong(),
                            );
                        });
                    }
                });
                let detail = match st.conn_status {
                    ConnStatus::Connected => {
                        let s = st.call_status.label();
                        format!("{}  ·  {}:{}", s, st.config.server_host, st.config.tcp_port)
                    }
                    _ => format!("{}:{}", st.config.server_host, st.config.tcp_port),
                };
                ui.label(egui::RichText::new(detail).color(Color32::GRAY).size(12.0));
            });

        ui.separator();

        ui.collapsing("Connection & Settings", |ui| {
            ui.horizontal(|ui| {
                ui.label("Host:");
                ui.text_edit_singleline(&mut st.config.server_host);
            });
            ui.horizontal(|ui| {
                ui.label("TCP port:");
                ui.add(egui::DragValue::new(&mut st.config.tcp_port));
            });
            ui.horizontal(|ui| {
                ui.label("UDP port:");
                ui.add(egui::DragValue::new(&mut st.config.udp_port));
            });
            ui.horizontal(|ui| {
                ui.label("Audio transport:");
                let before = st.config.audio_transport;
                egui::ComboBox::from_id_salt("audio_transport")
                    .selected_text(match st.config.audio_transport {
                        crate::config::AudioTransport::Udp => "UDP",
                        crate::config::AudioTransport::Tcp => "TCP",
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut st.config.audio_transport, crate::config::AudioTransport::Udp, "UDP (default)");
                        ui.selectable_value(&mut st.config.audio_transport, crate::config::AudioTransport::Tcp, "TCP (needs server netaudio_tcp_port)");
                    });
                if st.config.audio_transport != before {
                    let t = st.config.audio_transport;
                    let _ = st.config.save();
                    st.log(format!("audio transport set to {:?} (reconnect to apply)", t));
                }
            });
            ui.horizontal(|ui| {
                ui.label("Password:");
                ui.add(egui::TextEdit::singleline(&mut st.password).password(true));
            });
            ui.checkbox(&mut st.config.auto_connect, "Auto-connect on startup");
            if ui
                .checkbox(
                    &mut st.config.ctrl_tcp_aead,
                    "Encrypt control channel (ctrl_tcp_aead)",
                )
                .changed()
            {
                let _ = st.config.save();
            }
            if ui
                .checkbox(&mut st.config.record_mix, "Mix speaker + mic into one recording file")
                .changed()
            {
                let _ = st.config.save();
            }
            if ui
                .checkbox(&mut st.config.stop_record_on_hangup, "Stop recording on hangup")
                .changed()
            {
                let _ = st.config.save();
            }

            let mics = crate::audio_devices::input_devices();
            let spks = crate::audio_devices::output_devices();
            let mic_label = st
                .config
                .mic_device
                .clone()
                .or_else(crate::audio_devices::default_input_name)
                .unwrap_or_else(|| "default".into());
            egui::ComboBox::from_label("Microphone")
                .selected_text(mic_label)
                .show_ui(ui, |ui| {
                    for d in &mics {
                        ui.selectable_value(&mut st.config.mic_device, Some(d.name.clone()), &d.name);
                    }
                });
            let spk_label = st
                .config
                .spk_device
                .clone()
                .or_else(crate::audio_devices::default_output_name)
                .unwrap_or_else(|| "default".into());
            egui::ComboBox::from_label("Speaker")
                .selected_text(spk_label)
                .show_ui(ui, |ui| {
                    for d in &spks {
                        ui.selectable_value(&mut st.config.spk_device, Some(d.name.clone()), &d.name);
                    }
                });

            ui.horizontal(|ui| {
                if ui.button("Connect").clicked() {
                    let _ = app.cmd_tx.send(ControlCmd::Connect);
                    let _ = crate::config::store_password(&st.password);
                    let _ = st.config.save();
                }
                if ui.button("Disconnect").clicked() {
                    let _ = app.cmd_tx.send(ControlCmd::Disconnect);
                }
                if ui.button("Save Settings").clicked() {
                    let _ = crate::config::store_password(&st.password);
                    let _ = st.config.save();
                }
            });
        });

        // --- Audio volume & levels -------------------------------------------
        ui.horizontal(|ui| {
            ui.label("Mic:");
            if ui
                .add(egui::Slider::new(&mut st.config.mic_volume, 0.0..=2.0).show_value(false))
                .changed()
            {
                app.audio_controls.set_mic_volume(st.config.mic_volume);
            }
            ui.add(
                egui::ProgressBar::new(st.mic_level.clamp(0.0, 1.0))
                    .desired_width(70.0),
            );
        });
        ui.horizontal(|ui| {
            ui.label("Spk:");
            if ui
                .add(egui::Slider::new(&mut st.config.spk_volume, 0.0..=2.0).show_value(false))
                .changed()
            {
                app.audio_controls.set_spk_volume(st.config.spk_volume);
            }
            ui.add(
                egui::ProgressBar::new(st.spk_level.clamp(0.0, 1.0))
                    .desired_width(70.0),
            );
        });

        ui.horizontal(|ui| {
            if ui
                .checkbox(&mut st.config.noise_cancel, "Noise cancel")
                .changed()
            {
                app.audio_controls.set_noise_cancel(st.config.noise_cancel);
                let _ = st.config.save();
            }
            ui.add_enabled_ui(st.config.noise_cancel, |ui| {
                if ui
                    .add(
                        egui::Slider::new(&mut st.config.noise_strength, 0.0..=1.0)
                            .show_value(false),
                    )
                    .changed()
                {
                    app.audio_controls
                        .set_noise_strength(st.config.noise_strength);
                }
            });
        });

        ui.horizontal(|ui| {
            if ui
                .checkbox(&mut st.config.echo_cancel, "Echo cancel")
                .changed()
            {
                app.audio_controls.set_echo_cancel(st.config.echo_cancel);
                let _ = st.config.save();
            }
            if ui
                .checkbox(&mut st.config.agc, "AGC")
                .on_hover_text("Automatic gain control (WebRTC AGC2)")
                .changed()
            {
                app.audio_controls.set_agc(st.config.agc);
                let _ = st.config.save();
            }
            if ui
                .checkbox(&mut st.config.silence_gate, "Silence gate")
                .on_hover_text("Suppress background noise between words (WebRTC VAD)")
                .changed()
            {
                app.audio_controls
                    .set_silence_gate(st.config.silence_gate);
                let _ = st.config.save();
            }
        });

        ui.separator();

        ui.label("Number:");
        ui.add(
            egui::TextEdit::singleline(&mut st.number_input)
                .desired_width(f32::INFINITY)
                .font(egui::FontId::proportional(24.0)),
        );

        ui.horizontal(|ui| {
            if ui.button("Clear").clicked() {
                st.number_input.clear();
            }
            if ui.button("Backspace").clicked() {
                st.number_input.pop();
            }
        });

        let keys = ["1", "2", "3", "4", "5", "6", "7", "8", "9", "*", "0", "#"];
        let send_dtmf = matches!(st.call_status, CallStatus::Connected);
        for row in keys.chunks(3) {
            ui.horizontal(|ui| {
                for k in row {
                    if ui.add_sized([80.0, 44.0], egui::Button::new(*k)).clicked() {
                        if send_dtmf {
                            let _ = app.cmd_tx.send(ControlCmd::SendDtmf((*k).to_string()));
                            st.log(format!("DTMF: {}", k));
                        } else {
                            st.number_input.push_str(k);
                        }
                    }
                }
            });
        }

        ui.separator();

        // --- Call controls ---------------------------------------------------
        let is_connected = st.conn_status == ConnStatus::Connected;
        let can_call = is_connected && !in_call && !st.number_input.trim().is_empty();
        let can_hangup = is_connected && in_call;
        let is_incoming = matches!(st.call_status, CallStatus::Incoming(_));
        let is_talking = matches!(st.call_status, CallStatus::Connected);
        let is_on_hold = matches!(st.call_status, CallStatus::OnHold);

        // First row: big Call (left) and big Hang Up (right)
        let btn_w = (ui.available_width() - 8.0) / 2.0;
        ui.horizontal(|ui| {
            let call_fill = if can_call {
                Color32::from_rgb(40, 160, 70)
            } else {
                Color32::from_rgb(55, 75, 60)
            };
            let call_btn = egui::Button::new(
                egui::RichText::new("Call").size(18.0).strong().color(Color32::WHITE),
            )
            .fill(call_fill)
            .min_size([btn_w, 46.0].into());
            if ui.add_enabled(can_call, call_btn).clicked() {
                let num = st.number_input.clone();
                let _ = app.cmd_tx.send(ControlCmd::Dial(num));
                st.call_status = CallStatus::Outgoing;
            }

            let hang_fill = if can_hangup {
                Color32::from_rgb(200, 45, 45)
            } else {
                Color32::from_rgb(80, 50, 50)
            };
            let hang_btn = egui::Button::new(
                egui::RichText::new("Hang Up").size(18.0).strong().color(Color32::WHITE),
            )
            .fill(hang_fill)
            .min_size([btn_w, 46.0].into());
            if ui.add_enabled(can_hangup, hang_btn).clicked() {
                let _ = app.cmd_tx.send(ControlCmd::Hangup);
            }
        });

        ui.add_space(4.0);

        // Second row: Answer, Mute, Hold/Resume, Record
        let muted = st.mute.load(std::sync::atomic::Ordering::Relaxed);
        ui.horizontal(|ui| {
            let ans_fill = if is_incoming {
                Color32::from_rgb(60, 130, 230)
            } else {
                Color32::from_rgb(55, 60, 70)
            };
            if ui
                .add_enabled(
                    is_connected && is_incoming,
                    egui::Button::new("Answer").fill(ans_fill),
                )
                .clicked()
            {
                let _ = app.cmd_tx.send(ControlCmd::Answer);
            }

            let mute_btn = if muted {
                egui::Button::new("Unmute").fill(Color32::from_rgb(200, 130, 30))
            } else {
                egui::Button::new("Mute")
            };
            if ui.add(mute_btn).clicked() {
                st.mute.store(!muted, std::sync::atomic::Ordering::Relaxed);
            }

            if is_on_hold {
                if ui
                    .add_enabled(
                        is_connected,
                        egui::Button::new("Resume").fill(Color32::from_rgb(60, 160, 90)),
                    )
                    .clicked()
                {
                    let _ = app.cmd_tx.send(ControlCmd::Resume);
                    // Baresip does not emit a local hold/resume event, so
                    // update the UI immediately instead of waiting for one.
                    st.call_status = CallStatus::Connected;
                }
            } else if ui
                .add_enabled(is_connected && is_talking, egui::Button::new("Hold"))
                .clicked()
            {
                let _ = app.cmd_tx.send(ControlCmd::Hold);
                st.call_status = CallStatus::OnHold;
            }

            let rec_btn = if app.recording {
                egui::Button::new("Stop Rec").fill(Color32::from_rgb(200, 45, 45))
            } else {
                egui::Button::new("Record")
            };
            if ui.add(rec_btn).clicked() {
                toggle_record = true;
            }
        });

        if let Some(files) = &app.last_rec_dir {
            if app.recording {
                ui.small(format!("Recording: {}", files));
            }
        }

        ui.separator();
        egui::ScrollArea::vertical().max_height(130.0).show(ui, |ui| {
            for l in &st.logs {
                ui.label(egui::RichText::new(l).size(13.0));
            }
        });

        // keyboard shortcuts
        if ctx.input(|i| i.key_pressed(egui::Key::Enter)) && can_call {
            let num = st.number_input.clone();
            let _ = app.cmd_tx.send(ControlCmd::Dial(num));
            st.call_status = CallStatus::Outgoing;
        }
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) && can_hangup {
            let _ = app.cmd_tx.send(ControlCmd::Hangup);
        }
    }

    if toggle_record {
        if app.recording {
            app.stop_recording();
        } else {
            app.start_recording();
        }
    }
}

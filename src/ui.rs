use crate::app::ComeBackPhoneApp;
use crate::control::ControlCmd;
use crate::state::{CallStatus, ConnStatus};
use egui::Color32;

pub fn draw(app: &mut ComeBackPhoneApp, ui: &mut egui::Ui) {
    let mut st = app.rt.block_on(app.state.lock());
    let ctx = ui.ctx().clone();

    ui.heading("ComeBack Phone");

    let status_color = match st.conn_status {
        ConnStatus::Connected => Color32::GREEN,
        ConnStatus::Connecting => Color32::YELLOW,
        _ => Color32::RED,
    };
    ui.horizontal(|ui| {
        ui.label("Status:");
        ui.colored_label(status_color, format!("{:?}", st.conn_status));
    });

    ui.separator();

    ui.collapsing("Connection & Settings", |ui| {
        ui.horizontal(|ui| { ui.label("Host:"); ui.text_edit_singleline(&mut st.config.server_host); });
        ui.horizontal(|ui| { ui.label("TCP port:"); ui.add(egui::DragValue::new(&mut st.config.tcp_port)); });
        ui.horizontal(|ui| { ui.label("UDP port:"); ui.add(egui::DragValue::new(&mut st.config.udp_port)); });
        ui.horizontal(|ui| { ui.label("Password:"); ui.add(egui::TextEdit::singleline(&mut st.password).password(true)); });

        let mics = crate::audio_devices::input_devices();
        let spks = crate::audio_devices::output_devices();
        egui::ComboBox::from_label("Microphone")
            .selected_text(st.config.mic_device.clone().unwrap_or_default())
            .show_ui(ui, |ui| {
                for d in &mics {
                    ui.selectable_value(&mut st.config.mic_device, Some(d.name.clone()), &d.name);
                }
            });
        egui::ComboBox::from_label("Speaker")
            .selected_text(st.config.spk_device.clone().unwrap_or_default())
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
        });
    });

    ui.horizontal(|ui| {
        ui.label("Mic");
        ui.add(egui::ProgressBar::new(st.mic_level.clamp(0.0, 1.0)));
        ui.label("Spk");
        ui.add(egui::ProgressBar::new(st.spk_level.clamp(0.0, 1.0)));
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
    for row in keys.chunks(3) {
        ui.horizontal(|ui| {
            for k in row {
                if ui.add_sized([80.0, 50.0], egui::Button::new(*k)).clicked() {
                    st.number_input.push_str(k);
                }
            }
        });
    }

    ui.separator();

    ui.label(format!("Call: {:?}", st.call_status));
    if let Some(start) = st.call_start {
        let dur = start.elapsed();
        ui.label(format!("Duration: {}s", dur.as_secs()));
    }
    if let Some(caller) = &st.incoming_caller {
        ui.label(format!("Incoming: {}", caller));
    }

    ui.horizontal(|ui| {
        if ui.add(egui::Button::new("Call").fill(Color32::GREEN)).clicked() {
            let num = st.number_input.clone();
            if !num.trim().is_empty() {
                let _ = app.cmd_tx.send(ControlCmd::Dial(num));
                st.call_status = CallStatus::Outgoing;
            }
        }
        if ui.button("Answer").clicked() {
            let _ = app.cmd_tx.send(ControlCmd::Answer);
        }
        if ui.add(egui::Button::new("Hang Up").fill(Color32::RED)).clicked() {
            let _ = app.cmd_tx.send(ControlCmd::Hangup);
        }
    });
    ui.horizontal(|ui| {
        if ui.button("Mute").clicked() {
            let m = st.mute.clone();
            let cur = m.load(std::sync::atomic::Ordering::Relaxed);
            m.store(!cur, std::sync::atomic::Ordering::Relaxed);
        }
        if ui.button("Hold").clicked() {
            let _ = app.cmd_tx.send(ControlCmd::Hold);
        }
        if ui.button("Resume").clicked() {
            let _ = app.cmd_tx.send(ControlCmd::Resume);
        }
    });
    ui.label(if st.mute.load(std::sync::atomic::Ordering::Relaxed) { "Muted" } else { "Unmuted" });

    ui.separator();
    egui::ScrollArea::vertical().max_height(120.0).show(ui, |ui| {
        for l in &st.logs {
            ui.small(l);
        }
    });

    // keyboard
    if ctx.input(|i| i.key_pressed(egui::Key::Enter)) {
        let num = st.number_input.clone();
        if !num.trim().is_empty() {
            let _ = app.cmd_tx.send(ControlCmd::Dial(num));
            st.call_status = CallStatus::Outgoing;
        }
    }
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        let _ = app.cmd_tx.send(ControlCmd::Hangup);
    }
}

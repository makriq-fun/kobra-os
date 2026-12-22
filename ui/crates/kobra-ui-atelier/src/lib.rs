pub mod fbdev;

use kobra_ui_core::*;
use slint::{Color, ComponentHandle, Image, ModelRc, SharedString, VecModel};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

slint::include_modules!();

#[derive(Default)]
struct SyncCache {
    lang: Option<Language>,
    qr_url: String,
    mesh_sig: (bool, Option<u8>, i32, i32),
    job_thumb_name: String,
    featured_key: String,
    internal_previews: Vec<(String, Option<Preview>, bool)>,
    usb_previews: Vec<(String, Option<Preview>, bool)>,
    history_key: String,
    profiles_key: String,
    wifi_key: String,
    macros_key: String,
    logs_key: String,
    stealth_modes: Option<[bool; 4]>,
    /// Large preview of the file open on the details page, pushed once ready.
    detail: Option<(String, Preview, bool)>,
}

fn state_to_code(s: PrinterState) -> i32 {
    match s {
        PrinterState::Initializing => 0,
        PrinterState::Ready => 1,
        PrinterState::Heating => 2,
        PrinterState::Printing => 3,
        PrinterState::Paused => 4,
        PrinterState::Complete => 5,
        PrinterState::Cancelled => 6,
        PrinterState::Error => 7,
        PrinterState::EmergencyStop => 8,
        PrinterState::Disconnected => 9,
    }
}

fn sync_strings(ui: &AtelierWindow, lang: Language) {
    let s = Strings::for_lang(lang);
    let g = ui.global::<AtelierStrings>();
    g.set_is_ru(lang == Language::Ru);

    g.set_nav_home(s.nav_home.into());
    g.set_nav_files(s.nav_files.into());
    g.set_nav_control(s.nav_control.into());
    g.set_nav_menu(s.nav_menu.into());
    g.set_nav_filament(s.nav_filament.into());
    g.set_estop_short(s.estop_short.into());
    g.set_wifi_offline_short(s.wifi_offline_short.into());

    g.set_nozzle(s.nozzle.into());
    g.set_bed(s.bed.into());
    g.set_fan_part(s.fan_part.into());
    g.set_speed(s.speed.into());
    g.set_flow(s.flow.into());
    g.set_z_offset(s.z_offset.into());
    g.set_cooldown(s.cooldown.into());
    g.set_preheat(s.preheat.into());
    g.set_heater_off(s.heater_off.into());
    g.set_step_prefix(s.step_prefix.into());
    g.set_latest_file(s.latest_file.into());
    g.set_ready_to_print(s.ready_to_print.into());
    g.set_choose_gcode(s.choose_gcode.into());
    g.set_open_files(s.open_files.into());

    g.set_start_print(s.start_print.into());
    g.set_pause(s.pause.into());
    g.set_resume(s.resume.into());
    g.set_cancel(s.cancel.into());
    g.set_reprint(s.reprint.into());
    g.set_delete(s.delete.into());
    g.set_elapsed(s.elapsed.into());
    g.set_remaining(s.remaining.into());
    g.set_layer(s.layer.into());
    g.set_internal_storage(s.internal_storage.into());
    g.set_usb_storage(s.usb_storage.into());
    g.set_history(s.history.into());
    g.set_no_usb(s.no_usb.into());
    g.set_eject_usb(s.eject_usb.into());
    g.set_files_count_prefix(s.files_count_prefix.into());
    g.set_no_history(s.no_history.into());
    g.set_no_files(s.no_files.into());
    g.set_fact_time(s.fact_time.into());
    g.set_fact_material(s.fact_material.into());
    g.set_fact_temps(s.fact_temps.into());
    g.set_printer_busy(s.printer_busy.into());
    g.set_unit_mm(s.unit_mm.into());
    g.set_unit_hz(s.unit_hz.into());

    g.set_axes(s.axes.into());
    g.set_tab_heat(s.tab_heat.into());
    g.set_profile_prefix(s.profile_prefix.into());
    g.set_motion_locked(s.motion_locked.into());
    g.set_motors_short(s.motors_short.into());
    g.set_extruder_ready(s.extruder_ready.into());
    g.set_load_filament(s.load_filament.into());
    g.set_unload_filament(s.unload_filament.into());
    g.set_extrude(s.extrude.into());
    g.set_retract(s.retract.into());
    g.set_cold_extrude_warn(s.cold_extrude_warn.into());
    g.set_manual_feed_hint(s.manual_feed_hint.into());

    g.set_section_calibration(s.section_calibration.into());
    g.set_section_system(s.section_system.into());
    g.set_unsaved_upper(s.unsaved_upper.into());
    g.set_unsaved_badge(s.unsaved_badge.into());
    g.set_bed_mesh(s.bed_mesh.into());
    g.set_no_mesh_short(s.no_mesh_short.into());
    g.set_no_mesh_loaded(s.no_mesh_loaded.into());
    g.set_calibrate_mesh(s.calibrate_mesh.into());
    g.set_mesh_range(s.mesh_range.into());
    g.set_menu_z_pa(s.menu_z_pa.into());
    g.set_z_and_pa_title(s.z_and_pa_title.into());
    g.set_pid_tune(s.pid_tune.into());
    g.set_menu_pid_detail(s.menu_pid_detail.into());
    g.set_pid_hotend(s.pid_hotend.into());
    g.set_pid_bed(s.pid_bed.into());
    g.set_pid_start(s.pid_start.into());
    g.set_input_shaper(s.input_shaper.into());
    g.set_frequency(s.frequency.into());
    g.set_shaper_auto(s.shaper_auto.into());
    g.set_shaper_accel_missing(s.shaper_accel_missing.into());
    g.set_shaper_measure(s.shaper_measure.into());
    g.set_menu_tmc_detail(s.menu_tmc_detail.into());
    g.set_tmc_drivers_title(s.tmc_drivers_title.into());
    g.set_tmc_unavailable(s.tmc_unavailable.into());
    g.set_tmc_locked_hint(s.tmc_locked_hint.into());
    g.set_tmc_hint(s.tmc_hint.into());
    g.set_save_config(s.save_config.into());

    g.set_network(s.network.into());
    g.set_menu_wifi_offline(s.menu_wifi_offline.into());
    g.set_display(s.display.into());
    g.set_display_and_sound(s.display_and_sound.into());
    g.set_macros(s.macros.into());
    g.set_diagnostics(s.diagnostics.into());
    g.set_menu_diag_detail(s.menu_diag_detail.into());
    g.set_log_singular(s.log_singular.into());
    g.set_wifi_scan(s.wifi_scan.into());
    g.set_wifi_disconnect(s.wifi_disconnect.into());
    g.set_wifi_is_off(s.wifi_is_off.into());
    g.set_wifi_none_found(s.wifi_none_found.into());
    g.set_scan_for_mainsail(s.scan_for_mainsail.into());
    g.set_tap_to_close(s.tap_to_close.into());
    g.set_enter_password(s.enter_password.into());
    g.set_wifi_connect(s.wifi_connect.into());
    g.set_pwd_hide(s.pwd_hide.into());
    g.set_pwd_show(s.pwd_show.into());
    g.set_key_space(s.key_space.into());
    g.set_key_clear(s.key_clear.into());
    g.set_brightness(s.brightness.into());
    g.set_screen_timeout(s.screen_timeout.into());
    g.set_sleep_now(s.sleep_now.into());
    g.set_tap_to_wake(s.tap_to_wake.into());
    g.set_sound_alerts(s.sound_alerts.into());
    g.set_buzzer_pwm4(s.buzzer_pwm4.into());
    g.set_hw_unsupported(s.hw_unsupported.into());
    g.set_language_label(s.language_label.into());
    g.set_never(s.never.into());
    g.set_min_unit(s.min_unit.into());
    g.set_restart_klipper(s.restart_klipper.into());
    g.set_restart_moonraker(s.restart_moonraker.into());
    g.set_reboot_soc(s.reboot_soc.into());
    g.set_slot_update(s.slot_update.into());
    g.set_slot_rollback(s.slot_rollback.into());
    g.set_slot_stock(s.slot_stock.into());
    g.set_retry(s.retry.into());
    g.set_clear(s.clear.into());
    g.set_all(s.all.into());
    g.set_errors_only(s.errors_only.into());

    g.set_confirm_cancel_title(s.confirm_cancel_title.into());
    g.set_confirm_cancel_body(s.confirm_cancel_body.into());
    g.set_confirm_cancel_yes(s.confirm_cancel_yes.into());
    g.set_confirm_delete_title(s.confirm_delete_title.into());
    g.set_confirm_rollback_title(s.confirm_rollback_title.into());
    g.set_confirm_rollback_body(s.confirm_rollback_body.into());
    g.set_confirm_stock_title(s.confirm_stock_title.into());
    g.set_confirm_stock_body(s.confirm_stock_body.into());
    g.set_confirm_update_title(s.confirm_update_title.into());
    g.set_confirm_update_body(s.confirm_update_body.into());
    g.set_confirm_save_title(s.confirm_save_title.into());
    g.set_confirm_save_body(s.confirm_save_body.into());
    g.set_confirm_reboot_body(s.confirm_reboot_body.into());
    g.set_confirm_yes(s.confirm_yes.into());
    g.set_confirm_no(s.confirm_no.into());
    g.set_klipper_error(s.klipper_error.into());
    g.set_estop_title(s.estop_title.into());
    g.set_estop_desc(s.estop_desc.into());
    g.set_disconnected_title(s.disconnected_title.into());
    g.set_disconnected_desc(s.disconnected_desc.into());
    g.set_init_title(s.init_title.into());
    g.set_sim_drawer_title(s.sim_drawer_title.into());
    g.set_sim_recovery(s.sim_recovery.into());
}

fn file_thumbnail_image(f: &GcodeFile, size: u32) -> Image {
    if let Some(pixels) = f.preview.as_ref().and_then(Preview::pixels) {
        return Image::from_rgba8(pixels);
    }
    render_thumbnail(f.thumbnail, VisualTheme::AtelierDark, size)
}

/// Material from the file list, or from the G-code itself once the preview
/// worker has read it; empty when neither knows.
fn file_material(f: &GcodeFile) -> String {
    if !f.material.is_empty() {
        return f.material.clone();
    }
    f.preview.as_ref().and_then(Preview::material).unwrap_or_default()
}

fn duration_label(seconds: u32, language: Language) -> String {
    if language == Language::En {
        return format_duration(seconds);
    }
    let minutes = seconds / 60;
    if minutes >= 60 {
        format!("{} ч {:02} мин", minutes / 60, minutes % 60)
    } else if minutes > 0 && seconds % 60 == 0 {
        format!("{minutes} мин")
    } else if minutes > 0 {
        format!("{minutes} мин {} с", seconds % 60)
    } else {
        format!("{seconds} с")
    }
}

fn to_file_items(files: &[GcodeFile], strings: &Strings) -> ModelRc<FileItemData> {
    let mut empty_plate = None;
    let items: Vec<FileItemData> = files
        .iter()
        .map(|f| FileItemData {
            id: f.id.clone().into(),
            name: f.name.clone().into(),
            material: file_material(f).into(),
            est_time: if f.est_time_sec == 0 { "—".into() } else { duration_label(f.est_time_sec, strings.lang).into() },
            // Unknown facts stay empty: USB and calibration files have no metadata.
            size_str: if f.size_mb >= 1.0 {
                format!("{:.1} {}", f.size_mb, strings.unit_mb)
            } else {
                format!("{:.0} {}", (f.size_mb * 1024.0).max(1.0), strings.unit_kb)
            }.into(),
            filament_str: if f.filament_g > 0.0 {
                format!("{:.1} {} ({:.1} {})", f.filament_g, strings.unit_g, f.filament_m, strings.unit_m)
            } else {
                String::new()
            }.into(),
            layers_str: if f.total_layers > 0 {
                strings.format_layers(f.total_layers, f.layer_height_mm)
            } else {
                String::new()
            }.into(),
            temps_str: if f.nozzle_temp == 0 { "—".into() } else { format!("{}°/{}°C", f.nozzle_temp, f.bed_temp).into() },
            modified: f.modified.clone().into(),
            swatch: f.preview.as_ref().and_then(Preview::colour).map_or(Color::default(), |[r, g, b]| Color::from_rgb_u8(r, g, b)),
            has_swatch: f.preview.as_ref().and_then(Preview::colour).is_some(),
            thumbnail: if f.thumbnail == ThumbnailKind::Empty && !f.preview.as_ref().is_some_and(Preview::ready) {
                empty_plate.get_or_insert_with(|| render_thumbnail(ThumbnailKind::Empty, VisualTheme::AtelierDark, 96)).clone()
            } else {
                file_thumbnail_image(f, 96)
            },
        })
        .collect();
    ModelRc::new(VecModel::from(items))
}

fn previews_changed(files: &[GcodeFile], cache: &mut Vec<(String, Option<Preview>, bool)>) -> bool {
    if files.len() == cache.len() && files.iter().zip(cache.iter()).all(|(f, (id, prev, ready))| {
        f.id == *id && match (&f.preview, prev) {
            (Some(current), Some(old)) => current.same_source(old) && current.ready() == *ready,
            (None, None) => true,
            _ => false,
        }
    }) {
        return false;
    }
    *cache = files.iter().map(|f| (f.id.clone(), f.preview.clone(), f.preview.as_ref().is_some_and(Preview::ready))).collect();
    true
}

fn sync_snapshot(ui: &AtelierWindow, snap: &PrinterSnapshot, cache: &mut SyncCache, force_lists: bool) {
    let strings = Strings::for_lang(snap.settings.language);
    let language_changed = cache.lang != Some(snap.settings.language);
    if language_changed {
        cache.lang = Some(snap.settings.language);
        sync_strings(ui, snap.settings.language);
    }

    ui.set_state_code(state_to_code(snap.state));
    ui.set_state_label(strings.state_label(snap.state).into());
    ui.set_init_progress(snap.init_progress_pct as i32);
    ui.set_init_stage(snap.init_stage.clone().into());
    ui.set_error_code(snap.error_code.clone().into());
    ui.set_error_message(snap.error_message.clone().into());
    ui.set_reconnect_sec(snap.reconnect_countdown_sec as i32);
    ui.set_screen_asleep(snap.settings.screen_asleep);
    ui.set_brightness_pct(snap.settings.brightness_pct as i32);

    if let Some(ref b) = snap.banner {
        ui.set_has_banner(true);
        ui.set_banner_level(match b.level {
            LogLevel::Info => 0,
            LogLevel::Warn => 1,
            LogLevel::Error => 2,
        });
        ui.set_banner_title(b.title.clone().into());
        ui.set_banner_detail(b.detail.clone().into());
    } else {
        ui.set_has_banner(false);
    }

    // Thermal & Fans
    ui.set_ext_cur(format!("{:.0}", snap.thermal.extruder_current).into());
    ui.set_ext_tgt(format!("{:.0}", snap.thermal.extruder_target).into());
    ui.set_ext_power(snap.thermal.extruder_power);
    ui.set_bed_cur(format!("{:.0}", snap.thermal.bed_current).into());
    ui.set_bed_tgt(format!("{:.0}", snap.thermal.bed_target).into());
    ui.set_bed_power(snap.thermal.bed_power);
    ui.set_part_fan_pct(snap.fans.part_fan_percent as i32);
    ui.set_hotend_fan_on(snap.fans.hotend_fan_on);
    ui.set_board_fan_on(snap.fans.board_fan_on);
    ui.set_can_extrude(snap.thermal.extruder_current >= 170.0);

    // Motion
    ui.set_pos_x(format!("{:.1}", snap.motion.x).into());
    ui.set_pos_y(format!("{:.1}", snap.motion.y).into());
    ui.set_pos_z(format!("{:.2}", snap.motion.z).into());
    let homed = snap.motion.homed_x && snap.motion.homed_y && snap.motion.homed_z;
    ui.set_homed_xyz(homed);
    ui.set_motors_on(snap.motion.motors_enabled);
    ui.set_xyz_summary(
        format!(
            "{}X{:.0}  Y{:.0}  Z{:.0}",
            if homed { "" } else { "? " },
            snap.motion.x,
            snap.motion.y,
            snap.motion.z
        )
        .into(),
    );

    let (mmin, mmax, mrange) = snap.calibration.mesh_stats();

    if let Some((id, preview, pushed)) = cache.detail.as_mut() {
        if !*pushed && preview.ready() {
            *pushed = true;
            if let Some(pixels) = preview.pixels() {
                ui.set_detail_image(Image::from_rgba8(pixels));
                ui.set_detail_image_id(id.as_str().into());
            }
        }
    }
    let internal_changed = previews_changed(&snap.internal_files, &mut cache.internal_previews);
    let usb_changed = previews_changed(&snap.usb_files, &mut cache.usb_previews);
    // Active Print
    if let Some(ref job) = snap.active_print {
        ui.set_job_name(job.filename.clone().into());
        if force_lists || internal_changed || usb_changed || cache.job_thumb_name != job.filename {
            cache.job_thumb_name = job.filename.clone();
            let img = snap
                .internal_files
                .iter()
                .find(|f| f.id == job.filename)
                .or_else(|| snap.internal_files.iter().find(|f| f.thumbnail != ThumbnailKind::Empty && f.name == job.filename))
                .or_else(|| snap.usb_files.iter().find(|f| f.id == job.filename || (ui.get_is_simulator() && f.name == job.filename)))
                .map(|f| file_thumbnail_image(f, 112))
                .unwrap_or_else(|| render_thumbnail(job.thumbnail, VisualTheme::AtelierDark, 112));
            ui.set_job_thumb(img);
        }
        ui.set_job_progress(job.progress);
        ui.set_job_pct_str(format!("{:.0}%", job.progress * 100.0).into());
        let layer_str = if job.total_layers > 0 {
            format!("{}/{}", job.current_layer, job.total_layers)
        } else if job.current_layer > 0 {
            job.current_layer.to_string()
        } else {
            "—".to_string()
        };
        ui.set_job_layer_str(layer_str.into());
        ui.set_job_elapsed_str(format_duration_hms(job.elapsed_sec).into());
        let remaining_str = if job.remaining_sec == 0
            && matches!(snap.state, PrinterState::Printing | PrinterState::Paused)
            && job.progress < 0.99
        {
            "—".to_string()
        } else {
            format_duration_hms(job.remaining_sec)
        };
        ui.set_job_remaining_str(remaining_str.into());
        ui.set_job_speed_pct(job.speed_factor as i32);
        ui.set_job_flow_pct(job.flow_factor as i32);
    }

    if let Some(first) = snap.internal_files.first() {
        ui.set_featured_id(first.id.clone().into());
        ui.set_featured_name(first.name.strip_suffix(".gcode").unwrap_or(&first.name).into());
        // Only what is known: calibration files have no time or weight metadata.
        let meta = [
            file_material(first),
            if first.est_time_sec > 0 { duration_label(first.est_time_sec, snap.settings.language) } else { String::new() },
            if first.filament_g > 0.0 { format!("{:.0} {}", first.filament_g, strings.unit_g) } else { String::new() },
        ];
        let meta: Vec<_> = meta.into_iter().filter(|part| !part.is_empty()).collect();
        ui.set_featured_meta(meta.join(" • ").into());
        if force_lists || internal_changed || cache.featured_key != first.id {
            cache.featured_key = first.id.clone();
            ui.set_featured_thumb(file_thumbnail_image(first, 96));
        }
    } else if !cache.featured_key.is_empty() {
        cache.featured_key.clear();
        ui.set_featured_id(Default::default());
        ui.set_featured_name(Default::default());
        ui.set_featured_meta(Default::default());
        ui.set_featured_thumb(Default::default());
    }

    // Files & History (refresh only on structural changes to eliminate idle CPU!)
    ui.set_usb_mounted(snap.usb_mounted);
    if force_lists || language_changed || internal_changed {
        ui.set_internal_files(to_file_items(&snap.internal_files, &strings));
    }
    if force_lists || language_changed || usb_changed {
        ui.set_usb_files(to_file_items(&snap.usb_files, &strings));
    }

    let h_key = format!(
        "{}:{}:{}",
        snap.settings.language.code(),
        snap.history.len(),
        snap.history.first().map(|h| h.filename.as_str()).unwrap_or("")
    );
    if force_lists || cache.history_key != h_key {
        cache.history_key = h_key;
        let hist: Vec<HistoryItemData> = snap
            .history
            .iter()
            .map(|h| HistoryItemData {
                filename: h.filename.clone().into(),
                outcome: strings.outcome_label(h.outcome).into(),
                outcome_code: match h.outcome {
                    JobOutcome::Completed => 0,
                    JobOutcome::Cancelled => 1,
                    JobOutcome::Error => 2,
                },
                duration: duration_label(h.duration_sec, snap.settings.language).into(),
                filament: format!("{:.1} {}", h.filament_g, strings.unit_g).into(),
                material: h.material.clone().into(),
                date_str: h.date_str.clone().into(),
            })
            .collect();
        ui.set_history_items(ModelRc::new(VecModel::from(hist)));
    }

    // Filament & Profiles
    let (fcode, fprog, ftxt) = match snap.filament_action {
        FilamentAction::Idle => (0, 0, String::new()),
        FilamentAction::HeatingForLoad { target } => (
            1,
            ((snap.thermal.extruder_current / target.max(1) as f32) * 100.0).clamp(5.0, 99.0) as i32,
            format!("{} ({:.0}°/{target}°C)", strings.heating_for_load, snap.thermal.extruder_current),
        ),
        FilamentAction::Loading { progress_pct } => (
            2,
            progress_pct as i32,
            format!("{} ({progress_pct}%)", strings.loading_filament),
        ),
        FilamentAction::HeatingForUnload { target } => (
            3,
            ((snap.thermal.extruder_current / target.max(1) as f32) * 100.0).clamp(5.0, 99.0) as i32,
            format!("{} ({:.0}°/{target}°C)", strings.heating_for_unload, snap.thermal.extruder_current),
        ),
        FilamentAction::Unloading { progress_pct } => (
            4,
            progress_pct as i32,
            format!("{} ({progress_pct}%)", strings.unloading_filament),
        ),
    };
    ui.set_filament_state_code(fcode);
    ui.set_filament_progress(fprog);
    ui.set_filament_status_text(ftxt.into());
    ui.set_active_profile_idx(snap.active_profile_index as i32);
    let p_key: String = snap
        .profiles
        .iter()
        .map(|p| format!("{}:{}:{}:{}:{:.3}|", p.name, p.nozzle_temp, p.bed_temp, p.fan_percent, p.pressure_advance))
        .collect();
    if force_lists || cache.profiles_key != p_key {
        cache.profiles_key = p_key;
        let profs: Vec<ProfileItemData> = snap
            .profiles
            .iter()
            .map(|p| ProfileItemData {
                name: p.name.clone().into(),
                nozzle_temp: p.nozzle_temp as i32,
                bed_temp: p.bed_temp as i32,
                fan_pct: p.fan_percent as i32,
                pa_str: format!("{:.3} s", p.pressure_advance).into(),
            })
            .collect();
        ui.set_profiles(ModelRc::new(VecModel::from(profs)));
    }

    // Calibration
    let probing_pt = match snap.calibration.active_task {
        CalibrationTask::BedMesh {
            probed_points,
            total_points,
        } => {
            ui.set_mesh_probing(true);
            ui.set_mesh_probe_status(
                format!("{} {}/{total_points}", strings.probing_point, probed_points + 1).into(),
            );
            Some(probed_points)
        }
        _ => {
            ui.set_mesh_probing(false);
            None
        }
    };
    ui.set_mesh_loaded(snap.calibration.mesh_loaded);
    ui.set_mesh_min(format!("{mmin:+.3}").into());
    ui.set_mesh_max(format!("{mmax:+.3}").into());
    ui.set_mesh_range(format!("{mrange:.3} mm").into());
    let mesh_sig = (
        snap.calibration.mesh_loaded,
        probing_pt,
        (mmin * 1000.0) as i32,
        (mmax * 1000.0) as i32,
    );
    if force_lists || cache.mesh_sig != mesh_sig {
        cache.mesh_sig = mesh_sig;
        ui.set_mesh_image(render_bed_mesh_heatmap(
            &snap.calibration.mesh_grid,
            snap.calibration.mesh_loaded,
            probing_pt,
            166,
            166,
            VisualTheme::AtelierDark,
        ));
    }

    ui.set_z_offset_str(format!("{:+.3}", snap.calibration.z_offset_mm).into());
    ui.set_pa_str(format!("{:.3}", snap.calibration.pressure_advance).into());
    ui.set_pid_ext_str(
        format!(
            "Kp:{:.2}  Ki:{:.2}  Kd:{:.2}",
            snap.calibration.pid_hotend.0, snap.calibration.pid_hotend.1, snap.calibration.pid_hotend.2
        )
        .into(),
    );
    ui.set_pid_bed_str(
        format!(
            "Kp:{:.2}  Ki:{:.2}  Kd:{:.1}",
            snap.calibration.pid_bed.0, snap.calibration.pid_bed.1, snap.calibration.pid_bed.2
        )
        .into(),
    );

    match snap.calibration.active_task {
        CalibrationTask::PidHotend {
            target,
            progress_pct,
        } => {
            ui.set_pid_running(true);
            ui.set_pid_progress(progress_pct as i32);
            ui.set_pid_status_text(format!("PID Extruder @ {target}°C").into());
        }
        CalibrationTask::PidBed {
            target,
            progress_pct,
        } => {
            ui.set_pid_running(true);
            ui.set_pid_progress(progress_pct as i32);
            ui.set_pid_status_text(format!("PID Bed @ {target}°C").into());
        }
        _ => ui.set_pid_running(false),
    }

    ui.set_shaper_x_type(snap.calibration.shaper_x_type.label().into());
    ui.set_shaper_x_freq(format!("{:.1}", snap.calibration.shaper_x_freq).into());
    ui.set_shaper_y_type(snap.calibration.shaper_y_type.label().into());
    ui.set_shaper_y_freq(format!("{:.1}", snap.calibration.shaper_y_freq).into());
    ui.set_accel_supported(snap.capabilities.accelerometer_auto_shaper);
    if cache.stealth_modes != snap.calibration.stealth_modes {
        cache.stealth_modes = snap.calibration.stealth_modes;
        let modes = cache.stealth_modes.map(Vec::from).unwrap_or_default();
        ui.set_stealth_modes(ModelRc::new(VecModel::from(modes)));
    }
    let (progress, status) = match snap.calibration.shaper_stage.as_str() {
        "preparing" => (5, strings.shaper_stage_label("preparing").unwrap_or("")),
        "measure_x" => (15, strings.shaper_stage_label("measure_x").unwrap_or("")),
        "fit_x" => (43, strings.shaper_stage_label("fit_x").unwrap_or("")),
        "measure_y" => (55, strings.shaper_stage_label("measure_y").unwrap_or("")),
        "fit_y" => (88, strings.shaper_stage_label("fit_y").unwrap_or("")),
        "complete" => (100, strings.shaper_stage_label("complete").unwrap_or("")),
        "error" => (0, snap.calibration.shaper_error.as_str()),
        _ => (0, ""),
    };
    if !status.is_empty() {
        ui.set_shaper_running((1..100).contains(&progress));
        ui.set_shaper_progress(progress);
        ui.set_shaper_status_text(status.into());
    } else {
        match snap.calibration.active_task {
            CalibrationTask::InputShaperSweep {
                axis_x,
                progress_pct,
            } => {
                ui.set_shaper_running(true);
                ui.set_shaper_progress(progress_pct as i32);
                ui.set_shaper_status_text(
                    format!(
                        "SHAPER_CALIBRATE Axis {} ({progress_pct}%)",
                        if axis_x { "X" } else { "Y" }
                    )
                    .into(),
                );
            }
            _ => {
                ui.set_shaper_running(false);
                ui.set_shaper_status_text("".into());
            }
        }
    }
    ui.set_unsaved_changes(snap.calibration.unsaved_changes);

    // Network & QR
    ui.set_wifi_enabled(snap.network.wifi_enabled);
    ui.set_wifi_connected(snap.network.connected);
    ui.set_wifi_scanning(snap.network.scanning);
    ui.set_wifi_ssid(snap.network.ssid.clone().into());
    ui.set_ip_address(snap.network.ip_address.clone().into());
    let url = snap.network.mainsail_url();
    ui.set_mainsail_url(url.clone().into());
    if cache.qr_url != url {
        cache.qr_url = url.clone();
        // Shown at 200x200 in the network page QR view.
        ui.set_qr_image(render_qr_code(&url, 200, [14, 16, 20], [244, 246, 250]));
    }
    let w_key: String = snap
        .network
        .networks
        .iter()
        .map(|n| format!("{}:{}:{}|", n.ssid, n.rssi_pct, n.connected))
        .collect();
    if force_lists || cache.wifi_key != w_key {
        cache.wifi_key = w_key;
        let nets: Vec<WifiItemData> = snap
            .network
            .networks
            .iter()
            .map(|n| WifiItemData {
                ssid: n.ssid.clone().into(),
                rssi_pct: n.rssi_pct as i32,
                secured: n.secured,
                connected: n.connected,
            })
            .collect();
        ui.set_wifi_networks(ModelRc::new(VecModel::from(nets)));
    }

    // Settings
    ui.set_screen_off_min(snap.settings.screen_off_min as i32);
    ui.set_sound_enabled(snap.settings.sound_enabled);
    ui.set_buzzer_supported(snap.capabilities.buzzer_pwm);

    // Macros
    let m_key = format!(
        "{}:{}:{}",
        snap.settings.language.code(),
        snap.macros.len(),
        snap.macros.first().map(|m| m.name.as_str()).unwrap_or("")
    );
    if force_lists || cache.macros_key != m_key {
        cache.macros_key = m_key;
        let macs: Vec<MacroItemData> = snap
            .macros
            .iter()
            .map(|m| MacroItemData {
                name: m.name.clone().into(),
                description: match snap.settings.language {
                    Language::Ru => m.description_ru.clone().into(),
                    Language::En => m.description_en.clone().into(),
                },
            })
            .collect();
        ui.set_macros(ModelRc::new(VecModel::from(macs)));
    }

    // Diagnostics & Logs
    let d = &snap.diagnostics;
    let free_ram = (d.ram_total_mib - d.ram_used_mib).max(0.0);
    ui.set_ram_str(format!("RAM {:.1}/{:.0}M (free {:.1}M)", d.ram_used_mib, d.ram_total_mib, free_ram).into());
    ui.set_ram_ratio(d.ram_used_mib / d.ram_total_mib.max(1.0));
    ui.set_cpu_str(format!("CPU {}% ({:.0}°C)", d.cpu_load_pct, d.soc_temp_c).into());
    ui.set_disk_str(format!("UDISK {:.2}/{:.1}G", d.storage_used_gib, d.storage_total_gib).into());
    ui.set_versions_str(
        format!(
            "Klipper {} • Moonraker {} • Mainsail {}",
            d.klipper_version, d.moonraker_version, d.mainsail_version
        )
        .into(),
    );
    let slot_label = if d.fallback_slot.is_empty() {
        format!("Kobra OS v{} • Slot {}", d.firmware_version, d.active_slot.to_uppercase())
    } else {
        format!(
            "Kobra OS v{} • Slot {} (backup {})",
            d.firmware_version,
            d.active_slot.to_uppercase(),
            d.fallback_slot.to_uppercase()
        )
    };
    ui.set_slot_str(slot_label.into());
    ui.set_has_fallback_slot(!d.fallback_slot.is_empty() && d.fallback_slot != d.active_slot);
    ui.set_has_usb_update(d.usb_update_available);

    let l_key = format!(
        "{}:{}",
        snap.logs.len(),
        snap.logs
            .first()
            .map(|l| format!("{}|{}", l.timestamp, l.message))
            .unwrap_or_default()
    );
    if force_lists || cache.logs_key != l_key {
        cache.logs_key = l_key;
        let log_items: Vec<LogItemData> = snap
            .logs
            .iter()
            .take(30)
            .map(|l| LogItemData {
                timestamp: l.timestamp.clone().into(),
                level: match l.level {
                    LogLevel::Info => 0,
                    LogLevel::Warn => 1,
                    LogLevel::Error => 2,
                },
                source: match l.source {
                    LogSource::Klipper => "Klipper".into(),
                    LogSource::Moonraker => "Moonrkr".into(),
                    LogSource::System => "System".into(),
                },
                message: l.message.clone().into(),
            })
            .collect();
        ui.set_logs(ModelRc::new(VecModel::from(log_items)));
    }
}

fn wire_callbacks(ui: &AtelierWindow, ctrl: SharedController, cache: Rc<RefCell<SyncCache>>) {
    ui.on_erase_last(|value| {
        let mut text = value.to_string();
        text.pop();
        text.into()
    });
    let refresh = {
        let ui_weak = ui.as_weak();
        let ctrl = ctrl.clone();
        let cache = cache.clone();
        move |force_lists: bool| {
            if let Some(u) = ui_weak.upgrade() {
                let snap = ctrl.borrow().snapshot();
                sync_snapshot(&u, &snap, &mut cache.borrow_mut(), force_lists);
            }
        }
    };

    {
        let c = ctrl.clone();
        let cache = cache.clone();
        let ui_weak = ui.as_weak();
        ui.on_detail_changed(move |id: SharedString| {
            let Some(u) = ui_weak.upgrade() else { return };
            u.set_detail_image_id(SharedString::new());
            let snap = c.borrow().snapshot();
            let preview = snap.internal_files.iter().chain(&snap.usb_files)
                .find(|f| f.id == id.as_str())
                .and_then(|f| f.preview.as_ref()?.detail());
            // Dropping the previous request cancels it if it has not started.
            cache.borrow_mut().detail = preview.map(|p| (id.to_string(), p, false));
        });
    }
    {
        let c = ctrl.clone();
        ui.on_user_touch(move || c.borrow_mut().notify_touch());
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_emergency_stop(move || {
            c.borrow_mut().printer().emergency_stop();
            r(false);
        });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_delta_extruder(move |d| {
            let cur = c.borrow().snapshot().thermal.extruder_target;
            let next = if cur < 1.0 && d > 0 { 200.0 } else { (cur + d as f32).max(0.0) };
            c.borrow_mut().printer().set_extruder_temp(next);
            r(false);
        });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_delta_bed(move |d| {
            let cur = c.borrow().snapshot().thermal.bed_target;
            let next = if cur < 1.0 && d > 0 { 60.0 } else { (cur + d as f32).max(0.0) };
            c.borrow_mut().printer().set_bed_temp(next);
            r(false);
        });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_delta_speed(move |d| {
            let cur = c.borrow().snapshot().active_print.map(|p| p.speed_factor).unwrap_or(100);
            c.borrow_mut().printer().set_speed_factor((cur as i32 + d).clamp(50, 200) as u16);
            r(false);
        });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_delta_flow(move |d| {
            let cur = c.borrow().snapshot().active_print.map(|p| p.flow_factor).unwrap_or(100);
            c.borrow_mut().printer().set_flow_factor((cur as i32 + d).clamp(75, 125) as u16);
            r(false);
        });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_delta_fan(move |d| {
            let cur = c.borrow().snapshot().fans.part_fan_percent as i32;
            c.borrow_mut().printer().set_part_fan((cur + d).clamp(0, 100) as u8);
            r(false);
        });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_delta_z_offset(move |d| {
            c.borrow_mut().printer().adjust_z_offset(d);
            r(false);
        });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_preheat_pla(move || {
            c.borrow_mut().printer().apply_profile_preheat(0);
            r(false);
        });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_preheat_petg(move || {
            c.borrow_mut().printer().apply_profile_preheat(1);
            r(false);
        });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_cooldown(move || {
            c.borrow_mut().printer().cooldown_all();
            r(false);
        });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_pause_resume(move || {
            let st = c.borrow().snapshot().state;
            if st == PrinterState::Paused {
                c.borrow_mut().printer().resume_print();
            } else {
                c.borrow_mut().printer().pause_print();
            }
            r(false);
        });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_cancel_print(move || {
            c.borrow_mut().printer().cancel_print();
            r(false);
        });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_start_print(move |id: SharedString| {
            c.borrow_mut().printer().start_print(id.as_str());
            r(false);
        });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_delete_file(move |id: SharedString| {
            c.borrow_mut().printer().delete_file(id.as_str());
            r(true);
        });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_reprint(move |name: SharedString| {
            c.borrow_mut().printer().reprint_by_name(name.as_str());
            r(false);
        });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_eject_usb(move || {
            c.borrow_mut().system().eject_usb();
            r(true);
        });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_jog(move |axis: SharedString, d| {
            if let Some(ch) = axis.chars().next() {
                c.borrow_mut().printer().jog_axis(ch, d);
                r(false);
            }
        });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_home_all(move || { c.borrow_mut().printer().home_all(); r(false); });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_home_xy(move || { c.borrow_mut().printer().home_xy(); r(false); });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_home_z(move || { c.borrow_mut().printer().home_z(); r(false); });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_motors_off(move || { c.borrow_mut().printer().motors_off(); r(false); });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_select_profile(move |idx| { c.borrow_mut().printer().select_profile(idx as usize); r(false); });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_apply_profile(move |idx| { c.borrow_mut().printer().apply_profile_preheat(idx as usize); r(false); });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_edit_profile_delta(move |idx, field: SharedString, d| {
            let mut prof = match c.borrow().snapshot().profiles.get(idx as usize) {
                Some(p) => p.clone(),
                None => return,
            };
            match field.as_str() {
                "nozzle" => prof.nozzle_temp = (prof.nozzle_temp as i32 + d).clamp(170, 265) as u16,
                "bed" => prof.bed_temp = (prof.bed_temp as i32 + d).clamp(0, 115) as u16,
                "fan" => prof.fan_percent = (prof.fan_percent as i32 + d).clamp(0, 100) as u8,
                "pa" => prof.pressure_advance = ((prof.pressure_advance + d as f32 * 0.001).clamp(0.0, 0.20) * 1000.0).round() / 1000.0,
                _ => {}
            }
            c.borrow_mut().printer().update_profile(idx as usize, prof);
            r(false);
        });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_filament_load(move || { c.borrow_mut().printer().start_filament_load(); r(false); });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_filament_unload(move || { c.borrow_mut().printer().start_filament_unload(); r(false); });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_filament_cancel(move || { c.borrow_mut().printer().cancel_filament_action(); r(false); });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_manual_extrude(move |l| { c.borrow_mut().printer().manual_extrude(l); r(false); });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_start_bed_mesh(move || { c.borrow_mut().printer().start_bed_mesh(); r(false); });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_clear_bed_mesh(move || { c.borrow_mut().printer().clear_bed_mesh(); r(false); });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_adjust_pa(move |d| {
            let cur = c.borrow().snapshot().calibration.pressure_advance;
            c.borrow_mut().printer().set_pressure_advance(cur + d);
            r(false);
        });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_start_pid_hotend(move |t| { c.borrow_mut().printer().start_pid_hotend(t as u16); r(false); });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_start_pid_bed(move |t| { c.borrow_mut().printer().start_pid_bed(t as u16); r(false); });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_cycle_shaper_x_type(move || {
            let cal = c.borrow().snapshot().calibration;
            let next = ShaperType::from_index((cal.shaper_x_type.index() + 1) % ShaperType::ALL.len());
            c.borrow_mut().printer().set_input_shaper(next, cal.shaper_x_freq, cal.shaper_y_type, cal.shaper_y_freq);
            r(false);
        });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_adjust_shaper_x_freq(move |d| {
            let cal = c.borrow().snapshot().calibration;
            c.borrow_mut().printer().set_input_shaper(cal.shaper_x_type, cal.shaper_x_freq + d, cal.shaper_y_type, cal.shaper_y_freq);
            r(false);
        });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_cycle_shaper_y_type(move || {
            let cal = c.borrow().snapshot().calibration;
            let next = ShaperType::from_index((cal.shaper_y_type.index() + 1) % ShaperType::ALL.len());
            c.borrow_mut().printer().set_input_shaper(cal.shaper_x_type, cal.shaper_x_freq, next, cal.shaper_y_freq);
            r(false);
        });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_adjust_shaper_y_freq(move |d| {
            let cal = c.borrow().snapshot().calibration;
            c.borrow_mut().printer().set_input_shaper(cal.shaper_x_type, cal.shaper_x_freq, cal.shaper_y_type, cal.shaper_y_freq + d);
            r(false);
        });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_start_shaper_auto(move || { c.borrow_mut().printer().start_input_shaper_calibrate(); r(false); });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_set_stepper_mode(move |axis, stealth| {
            if let Some(name) = ["stepper_x", "stepper_y", "stepper_z", "extruder"].get(axis as usize) {
                let mode = if stealth { "STEALTHCHOP" } else { "SPREADCYCLE" };
                c.borrow_mut().printer().run_gcode(&format!("SET_STEPPER_MODE STEPPER={name} MODE={mode}"));
                r(false);
            }
        });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_save_config(move || { c.borrow_mut().printer().save_config(); r(false); });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_toggle_wifi(move || {
            let en = c.borrow().snapshot().network.wifi_enabled;
            c.borrow_mut().system().toggle_wifi(!en);
            r(false);
        });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_scan_wifi(move || { c.borrow_mut().system().scan_wifi(); r(false); });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_connect_wifi(move |ssid: SharedString, pwd: SharedString| {
            c.borrow_mut().system().connect_wifi(ssid.as_str(), pwd.as_str());
            r(false);
        });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_disconnect_wifi(move || { c.borrow_mut().system().disconnect_wifi(); r(false); });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_delta_brightness(move |d| {
            let b = c.borrow().snapshot().settings.brightness_pct as i32;
            c.borrow_mut().system().set_brightness((b + d).clamp(10, 100) as u8);
            r(false);
        });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_set_screen_off(move |m| { c.borrow_mut().system().set_screen_off_minutes(m as u8); r(false); });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_sleep_now(move || { c.borrow_mut().system().set_screen_asleep(true); r(false); });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_wake_screen(move || { c.borrow_mut().notify_touch(); r(false); });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_toggle_sound(move || {
            let en = c.borrow().snapshot().settings.sound_enabled;
            c.borrow_mut().system().set_sound_enabled(!en);
            r(false);
        });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_set_language(move |lang: SharedString| {
            c.borrow_mut().system().set_language(Language::from_str_lossy(lang.as_str()));
            r(false);
        });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_run_macro(move |m: SharedString| { c.borrow_mut().printer().run_macro(m.as_str()); r(false); });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_restart_klipper(move || { c.borrow_mut().printer().restart_klipper(); r(false); });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_restart_moonraker(move || { c.borrow_mut().printer().restart_moonraker(); r(false); });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_reboot_soc(move || { c.borrow_mut().system().reboot_soc(); r(false); });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_usb_update(move || { c.borrow_mut().system().trigger_usb_update(); r(false); });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_rollback_slot(move || { c.borrow_mut().system().rollback_slot(); r(false); });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_switch_to_stock(move || { c.borrow_mut().system().switch_to_stock(); r(false); });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_retry_connection(move || { c.borrow_mut().printer().retry_connection(); r(false); });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_clear_banner(move || { c.borrow_mut().printer().clear_banner(); r(false); });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_clear_logs(move || { c.borrow_mut().printer().clear_logs(); r(false); });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_pick_scenario(move |s: SharedString| {
            if let Some(sc) = Scenario::from_str_lossy(s.as_str()) {
                c.borrow_mut().printer().set_scenario(sc);
                r(false);
            }
        });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_toggle_usb(move || { c.borrow_mut().system().toggle_usb_mounted(); r(true); });
    }
    {
        let c = ctrl.clone();
        let r = refresh.clone();
        ui.on_cycle_hw(move || { c.borrow_mut().cycle_hw_capabilities(); r(false); });
    }
}

/// Screen group used by `--subtab`: 0..2 are tabs, 3 the calibration pages and
/// 4 the system pages of the menu (the old fourth and fifth tabs).
fn screen_group(ui: &AtelierWindow) -> i32 {
    match (ui.get_active_nav(), ui.get_menu_page()) {
        (3, p) if p >= 10 => 4,
        (n, _) => n,
    }
}

fn apply_initial_screen(ui: &AtelierWindow, opts: &LaunchOptions) {
    if let Some(ref scr) = opts.screen {
        match scr.as_str() {
            "home" | "studio" => ui.set_active_nav(0),
            "files" => ui.set_active_nav(1),
            "control" | "motion" | "filament" => ui.set_active_nav(2),
            "menu" => { ui.set_active_nav(3); ui.set_menu_page(-1); }
            "calibrate" | "calib" | "mesh" => { ui.set_active_nav(3); ui.set_menu_page(0); }
            "system" | "wifi" | "settings" | "diag" | "macros" => { ui.set_active_nav(3); ui.set_menu_page(10); }
            _ => {}
        }
    }
    if let Some(ref sub) = opts.subtab {
        let idx = sub.parse::<i32>().ok().or_else(|| match (screen_group(ui), sub.as_str()) {
            (1, "internal" | "local") => Some(0),
            (1, "usb") => Some(1),
            (1, "history") => Some(2),
            (2, "motion" | "axes") => Some(0),
            (2, "filament") => Some(1),
            (2, "profiles") => Some(2),
            (2, "heat") => Some(3),
            (3, "mesh") => Some(0),
            (3, "z" | "pa" | "zpa") => Some(1),
            (3, "pid") => Some(2),
            (3, "shaper") => Some(3),
            (3, "tmc") => Some(4),
            (4, "wifi") => Some(0),
            (4, "settings") => Some(1),
            (4, "macros") => Some(2),
            (4, "diag" | "diagnostics" | "system") => Some(3),
            (4, "logs") => Some(4),
            _ => None,
        });
        if let Some(idx) = idx {
            match screen_group(ui) {
                1 => ui.set_files_subtab(idx),
                2 => ui.set_control_subtab(idx),
                3 => ui.set_menu_page(idx),
                4 => ui.set_menu_page(10 + idx),
                _ => {}
            }
        }
    }
}

pub fn run(opts: LaunchOptions) -> Result<(), Box<dyn std::error::Error>> {
    let ctrl: SharedController = Rc::new(RefCell::new(AppController::new(&opts)));
    let cache = Rc::new(RefCell::new(SyncCache::default()));

    if let Some(ref out_png) = opts.screenshot_out {
        let win = HeadlessPlatform::install();
        let ui = AtelierWindow::new()?;
        ui.set_is_simulator(ctrl.borrow().is_simulator());
        ui.set_animations_enabled(false);
        apply_initial_screen(&ui, &opts);
        let snap = ctrl.borrow().snapshot();
        sync_snapshot(&ui, &snap, &mut cache.borrow_mut(), true);
        ui.show()?;
        save_headless_png(&win, out_png)?;
        println!("Saved Atelier Dark screenshot -> {}", out_png.display());
        return Ok(());
    }

    if opts.device_mode {
        print_launch_banner("ATELIER DARK (R528 Device)", &opts);
        let fb = fbdev::Framebuffer::open(&opts.fb_device)?;
        let touch = fbdev::ResistiveTouch::open(&opts.touch_device, &opts.data_dir);
        let win = fbdev::FbdevPlatform::install(true);
        let ui = AtelierWindow::new()?;
        ui.set_is_simulator(false);
        ui.set_native_touch(true);
        apply_initial_screen(&ui, &opts);
        wire_callbacks(&ui, ctrl.clone(), cache.clone());

        let snap = ctrl.borrow().snapshot();
        sync_snapshot(&ui, &snap, &mut cache.borrow_mut(), true);
        ui.show()?;

        let ui_weak = ui.as_weak();
        let ctrl_t = ctrl.clone();
        let cache_t = cache.clone();
        let ctrl_sleep = ctrl.clone();
        let ctrl_wake = ctrl.clone();
        let ui_wake = ui.as_weak();
        let cache_wake = cache.clone();
        let ui_swipe_chk = ui.as_weak();
        let ui_swipe = ui.as_weak();
        let ctrl_swipe = ctrl.clone();

        fbdev::run_fbdev_loop(
            win,
            fb,
            touch,
            move |dt| {
                ctrl_t.borrow_mut().tick(dt);
                if let Some(u) = ui_weak.upgrade() {
                    let snap = ctrl_t.borrow().snapshot();
                    sync_snapshot(&u, &snap, &mut cache_t.borrow_mut(), false);
                }
            },
            move || ctrl_sleep.borrow().is_screen_asleep(),
            move || {
                ctrl_wake.borrow_mut().notify_touch();
                if let Some(u) = ui_wake.upgrade() {
                    let snap = ctrl_wake.borrow().snapshot();
                    sync_snapshot(&u, &snap, &mut cache_wake.borrow_mut(), false);
                }
            },
            move || {
                ui_swipe_chk
                    .upgrade()
                    .map(|u| !u.get_modal_open())
                    .unwrap_or(false)
            },
            move |delta| {
                if let Some(u) = ui_swipe.upgrade() {
                    let cur = u.get_active_nav();
                    let next = (cur + delta).clamp(0, 3);
                    if next != cur {
                        ctrl_swipe.borrow_mut().notify_touch();
                        u.set_active_nav(next);
                    }
                }
            },
        );
        return Ok(());
    }

    print_launch_banner("ATELIER DARK (Desktop)", &opts);
    let ui = AtelierWindow::new()?;
    ui.set_is_simulator(ctrl.borrow().is_simulator());
    apply_initial_screen(&ui, &opts);
    wire_callbacks(&ui, ctrl.clone(), cache.clone());

    let snap = ctrl.borrow().snapshot();
    sync_snapshot(&ui, &snap, &mut cache.borrow_mut(), true);

    let timer = slint::Timer::default();
    let ui_weak = ui.as_weak();
    let ctrl_t = ctrl.clone();
    let cache_t = cache.clone();
    timer.start(slint::TimerMode::Repeated, Duration::from_millis(100), move || {
        ctrl_t.borrow_mut().tick(0.1);
        if let Some(u) = ui_weak.upgrade() {
            let snap = ctrl_t.borrow().snapshot();
            sync_snapshot(&u, &snap, &mut cache_t.borrow_mut(), false);
        }
    });

    ui.run()?;
    Ok(())
}

#[cfg(test)]
mod touch_tests {
    use super::*;
    use slint::platform::{PointerEventButton, WindowEvent};
    use slint::LogicalPosition;

    #[test]
    fn portrait_controls_dispatch_the_expected_actions() {
        let window = HeadlessPlatform::install();
        let ui = AtelierWindow::new().unwrap();
        // A real G-code on the simulated USB stick exercises the toolpath previews.
        let usb = std::env::temp_dir().join(format!("atelier-touch-{}", std::process::id()));
        std::fs::create_dir_all(&usb).unwrap();
        let mut cube = String::from("G90\nM83\n; filament_colour = #F2754E\n; filament_type = PETG\n");
        for layer in 0..40 {
            let z = 0.2 + layer as f32 * 0.2;
            cube += &format!("G1 Z{z}\nG0 X100 Y100\nG1 X120 E1\nG1 Y120 E1\nG1 X100 E1\nG1 Y100 E1\n");
            // Solid bottom and top layers, like a slicer would print.
            if layer < 3 || layer >= 37 {
                for row in 0..25 {
                    let y = 100.4 + row as f32 * 0.8;
                    cube += &format!("G0 X100.4 Y{y}\nG1 X119.6 E0.5\n");
                }
            }
        }
        std::fs::write(usb.join("cube.gcode"), cube).unwrap();
        let opts = LaunchOptions { usb_dir: Some(usb.clone()), ..LaunchOptions::default() };
        let ctrl = Rc::new(RefCell::new(AppController::new_simulated(&opts)));
        let cache = Rc::new(RefCell::new(SyncCache::default()));
        ui.set_animations_enabled(false);
        wire_callbacks(&ui, ctrl.clone(), cache.clone());
        sync_snapshot(&ui, &ctrl.borrow().snapshot(), &mut cache.borrow_mut(), true);
        ui.show().unwrap();
        let tap = |x, y| {
            slint::platform::update_timers_and_animations();
            let position = LogicalPosition::new(x, y);
            let button = PointerEventButton::Left;
            window.dispatch_event(WindowEvent::PointerPressed { position, button });
            window.dispatch_event(WindowEvent::PointerReleased { position, button });
            slint::platform::update_timers_and_animations();
        };
        let preview = |name: &str| {
            if let Some(dir) = std::env::var_os("ATELIER_TEST_SHOTS") {
                save_headless_png(&window, &std::path::PathBuf::from(dir).join(name)).unwrap();
            }
        };

        // Layout: 40 px status bar, 384 px workspace (10 px gutter), 56 px dock with four tabs.
        tap(103., 450.);
        assert_eq!(ui.get_active_nav(), 1);
        tap(90., 190.);
        preview("detail.png");
        tap(37., 387.);
        assert_eq!(ui.get_confirm_kind(), 2);
        assert_eq!(ui.get_pending_delete_name().as_str(), ctrl.borrow().snapshot().internal_files[1].name);
        preview("confirm.png");
        tap(75., 430.);
        assert_eq!(ui.get_confirm_kind(), 0);
        assert_eq!(ctrl.borrow().snapshot().internal_files.len(), 4);

        // Opening a file asks the worker for a 150 px render ahead of list thumbnails.
        let id = ctrl.borrow().snapshot().usb_files[0].id.clone();
        ui.set_files_subtab(1);
        tap(90., 170.);
        let started = std::time::Instant::now();
        while ui.get_detail_image_id().is_empty() && started.elapsed() < Duration::from_secs(30) {
            std::thread::sleep(Duration::from_millis(20));
            sync_snapshot(&ui, &ctrl.borrow().snapshot(), &mut cache.borrow_mut(), false);
        }
        assert_eq!(ui.get_detail_image_id().as_str(), id);
        assert_eq!(ui.get_detail_image().size().width, 150);
        preview("usb-detail.png");
        tap(42., 82.);
        assert!(ui.get_detail_image_id().is_empty());
        ui.set_files_subtab(0);

        tap(42., 82.);
        tap(90., 190.);
        preview("reopened.png");
        tap(160., 387.);
        assert_eq!(ui.get_active_nav(), 0);
        assert_eq!(ui.get_job_name().as_str(), "Voron_Cube_PETG.gcode");
        ui.invoke_pick_scenario("ready".into());
        ui.invoke_clear_banner();

        // The menu tab opens the hub; a tile opens a page; the header goes back.
        tap(235., 450.);
        assert_eq!(ui.get_active_nav(), 3);
        assert_eq!(ui.get_menu_page(), -1);
        tap(70., 106.);
        assert_eq!(ui.get_menu_page(), 0);
        // Saving restarts Klipper, so the page asks first; "No" sends nothing.
        tap(200., 391.);
        assert_eq!(ui.get_confirm_kind(), 7);
        preview("save.png");
        tap(75., 430.);
        assert_eq!(ui.get_confirm_kind(), 0);
        tap(32., 72.);
        assert_eq!(ui.get_menu_page(), -1);

        // The address in the status bar opens the network page.
        tap(140., 20.);
        assert_eq!(ui.get_active_nav(), 3);
        assert_eq!(ui.get_menu_page(), 10);
        // The QR code opens over the page and any tap closes it again.
        tap(212., 387.);
        preview("qr.png");
        assert!(!ui.get_wifi_pwd_open());
        tap(136., 200.);
        tap(96., 230.);
        assert!(ui.get_wifi_pwd_open());
        let password = Rc::new(RefCell::new(String::new()));
        let output = password.clone();
        ui.on_connect_wifi(move |_, pwd| *output.borrow_mut() = pwd.to_string());
        preview("keyboard.png");
        tap(24., 190.);
        tap(130., 141.);
        tap(61., 190.);
        tap(220., 141.);
        preview("symbols.png");
        tap(24., 180.);
        tap(159., 395.);
        tap(61., 180.);
        tap(190., 447.);
        assert_eq!(password.borrow().as_str(), "aB2");
        assert!(!ui.get_wifi_pwd_open());

        ui.invoke_pick_scenario("printing".into());
        tap(37., 450.);
        assert_eq!(ui.get_state_code(), 3);
        tap(47., 267.);
        tap(230., 324.);
        assert_eq!(ui.get_job_speed_pct(), 110);
        // Holding + repeats the step after 450 ms; releasing adds nothing extra.
        let (position, button) = (LogicalPosition::new(230., 324.), PointerEventButton::Left);
        window.dispatch_event(WindowEvent::PointerPressed { position, button });
        for _ in 0..10 {
            std::thread::sleep(Duration::from_millis(100));
            slint::platform::update_timers_and_animations();
        }
        window.dispatch_event(WindowEvent::PointerReleased { position, button });
        slint::platform::update_timers_and_animations();
        let held = ui.get_job_speed_pct();
        assert!((130..=160).contains(&held), "speed after hold: {held}");
        tap(14., 324.);
        assert_eq!(ui.get_job_speed_pct(), held - 10);
        preview("tune.png");
        tap(80., 387.);
        assert_eq!(ui.get_state_code(), 4);
        ui.invoke_clear_banner();
        tap(212., 387.);
        assert_eq!(ui.get_confirm_kind(), 1);
        tap(231., 20.);
        assert_eq!(ui.get_state_code(), 8);
        assert_eq!(ui.get_confirm_kind(), 0);
        let _ = std::fs::remove_dir_all(&usb);
    }
}

mod ipc_client;
mod preview;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::mpsc;
use std::time::Duration;

use awb_protocol::{
    CameraInfo, ControlCommand, FocusMode, IdleFit, MirrorMode, TextPosition,
};
use gtk4::gdk;
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;

use crate::ipc_client::DiscoveredDevice;
use crate::preview::{load_system_font, render_preview_scene, PreviewScene};

const PREVIEW_W: u32 = 480;
const PREVIEW_H: u32 = 270;

fn main() -> glib::ExitCode {
    let app = adw::Application::builder()
        .application_id("com.awb.webcam.gui")
        .build();

    app.connect_activate(build_ui);
    app.run()
}

fn build_ui(app: &adw::Application) {
    let toast_overlay = adw::ToastOverlay::new();
    let show_toast = {
        let overlay = toast_overlay.clone();
        move |msg: &str| {
            overlay.add_toast(adw::Toast::new(msg));
        }
    };

    let view_stack = adw::ViewStack::new();
    let view_switcher = adw::ViewSwitcher::builder()
        .stack(&view_stack)
        .policy(adw::ViewSwitcherPolicy::Wide)
        .build();

    let header = adw::HeaderBar::builder()
        .title_widget(&view_switcher)
        .build();

    let toolbar_view = adw::ToolbarView::new();
    toolbar_view.add_top_bar(&header);
    toolbar_view.set_content(Some(&view_stack));
    toast_overlay.set_child(Some(&toolbar_view));

    let window = adw::ApplicationWindow::builder()
        .application(app)
        .title("Android Webcam Bridge")
        .default_width(720)
        .default_height(820)
        .content(&toast_overlay)
        .build();

    // =========================================================================
    // Page 1: Connect
    // =========================================================================
    let connect_page = adw::PreferencesPage::new();
    let daemon_group = adw::PreferencesGroup::builder()
        .title("Linux Daemon")
        .description("Start the virtual camera backend (PipeWire / v4l2loopback)")
        .build();

    let status_row = adw::ActionRow::builder()
        .title("Checking daemon...")
        .subtitle("Waiting for status")
        .build();
    daemon_group.add(&status_row);

    let backend_list = gtk4::StringList::new(&["PipeWire (Native)", "v4l2loopback (Discord)", "Both"]);
    let backend_row = adw::ComboRow::builder()
        .title("Virtual Camera Backend")
        .model(&backend_list)
        .selected(0)
        .build();
    daemon_group.add(&backend_row);

    let v4l2_row = adw::EntryRow::builder()
        .title("v4l2loopback Device")
        .text("/dev/video10")
        .build();
    daemon_group.add(&v4l2_row);

    let daemon_btn_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .margin_top(8)
        .build();
    let start_daemon_btn = gtk4::Button::builder()
        .label("Start Daemon")
        .css_classes(["suggested-action"])
        .hexpand(true)
        .build();
    let stop_daemon_btn = gtk4::Button::builder()
        .label("Stop Daemon")
        .css_classes(["destructive-action"])
        .hexpand(true)
        .build();
    daemon_btn_box.append(&start_daemon_btn);
    daemon_btn_box.append(&stop_daemon_btn);
    daemon_group.add(&daemon_btn_box);
    connect_page.add(&daemon_group);

    // Discovered devices group
    let devices_group = adw::PreferencesGroup::builder()
        .title("Discovered Phones")
        .description("USB (ADB) and Wi-Fi (mDNS) devices on your network")
        .build();
    let scan_btn = gtk4::Button::builder()
        .label("Scan USB & Wi-Fi")
        .build();
    let disconnect_btn = gtk4::Button::builder()
        .label("Disconnect Phone")
        .build();
    let scan_box = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .build();
    scan_box.append(&scan_btn);
    scan_box.append(&disconnect_btn);
    devices_group.set_header_suffix(Some(&scan_box));

    let devices_list_box = gtk4::ListBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .css_classes(["boxed-list"])
        .build();
    let empty_dev_row = adw::ActionRow::builder()
        .title("No scan run yet")
        .subtitle("Click \"Scan USB & Wi-Fi\" to discover devices")
        .build();
    devices_list_box.append(&empty_dev_row);
    devices_group.add(&devices_list_box);
    connect_page.add(&devices_group);

    // Manual Wi-Fi group
    let wifi_group = adw::PreferencesGroup::builder()
        .title("Manual Wi-Fi Pairing")
        .description("Connect directly using the IP and 6-digit PIN shown on the phone")
        .build();
    let wifi_addr_row = adw::EntryRow::builder()
        .title("Phone IP[:Port]")
        .text("192.168.1.50:4747")
        .build();
    let wifi_pin_row = adw::PasswordEntryRow::builder()
        .title("6-Digit PIN")
        .build();
    let wifi_connect_btn = gtk4::Button::builder()
        .label("Connect Wi-Fi")
        .css_classes(["suggested-action"])
        .margin_top(8)
        .build();
    wifi_group.add(&wifi_addr_row);
    wifi_group.add(&wifi_pin_row);
    wifi_group.add(&wifi_connect_btn);
    connect_page.add(&wifi_group);

    view_stack.add_titled_with_icon(
        &connect_page,
        Some("connect"),
        "Connect",
        "network-wireless-symbolic",
    );

    // =========================================================================
    // Page 2: Camera Controls
    // =========================================================================
    let cam_page = adw::PreferencesPage::new();

    let lens_group = adw::PreferencesGroup::builder()
        .title("Lens & Video Stream")
        .build();
    let known_cameras: Rc<RefCell<Vec<CameraInfo>>> = Rc::new(RefCell::new(Vec::new()));
    let lens_list = gtk4::StringList::new(&["Connect a phone to load lenses"]);
    let lens_row = adw::ComboRow::builder()
        .title("Active Camera / Lens")
        .model(&lens_list)
        .build();
    lens_group.add(&lens_row);

    let res_list = gtk4::StringList::new(&["640x480", "1280x720", "1920x1080"]);
    let res_row = adw::ComboRow::builder()
        .title("Resolution")
        .model(&res_list)
        .selected(1)
        .build();
    lens_group.add(&res_row);

    let fps_list = gtk4::StringList::new(&["15 fps", "24 fps", "30 fps"]);
    let fps_row = adw::ComboRow::builder()
        .title("Frame Rate")
        .model(&fps_list)
        .selected(2)
        .build();
    lens_group.add(&fps_row);

    let apply_video_btn = gtk4::Button::builder()
        .label("Apply Resolution & FPS")
        .css_classes(["suggested-action"])
        .margin_top(8)
        .build();
    lens_group.add(&apply_video_btn);
    cam_page.add(&lens_group);

    let optics_group = adw::PreferencesGroup::builder()
        .title("Optics & Exposure")
        .build();

    let zoom_scale = gtk4::Scale::with_range(gtk4::Orientation::Horizontal, 1.0, 8.0, 0.1);
    zoom_scale.set_value(1.0);
    zoom_scale.set_draw_value(true);
    zoom_scale.set_size_request(220, -1);
    let zoom_row = adw::ActionRow::builder().title("Zoom").build();
    zoom_row.add_suffix(&zoom_scale);
    optics_group.add(&zoom_row);

    let ev_scale = gtk4::Scale::with_range(gtk4::Orientation::Horizontal, -20.0, 20.0, 1.0);
    ev_scale.set_value(0.0);
    ev_scale.set_draw_value(true);
    ev_scale.set_size_request(220, -1);
    let ev_row = adw::ActionRow::builder().title("Exposure (EV)").build();
    ev_row.add_suffix(&ev_scale);
    optics_group.add(&ev_row);

    let torch_row = adw::SwitchRow::builder().title("Torch / Flashlight").build();
    optics_group.add(&torch_row);

    let manual_focus_row = adw::SwitchRow::builder().title("Manual Focus").build();
    optics_group.add(&manual_focus_row);

    let focus_scale = gtk4::Scale::with_range(gtk4::Orientation::Horizontal, 0.0, 10.0, 0.2);
    focus_scale.set_value(0.0);
    focus_scale.set_draw_value(true);
    focus_scale.set_size_request(220, -1);
    focus_scale.set_sensitive(false);
    let focus_row = adw::ActionRow::builder().title("Focus Distance").build();
    focus_row.add_suffix(&focus_scale);
    optics_group.add(&focus_row);
    cam_page.add(&optics_group);

    let host_group = adw::PreferencesGroup::builder()
        .title("Linux Output Transform")
        .build();
    let rot_list = gtk4::StringList::new(&["0 deg", "90 deg", "180 deg", "270 deg"]);
    let rot_row = adw::ComboRow::builder()
        .title("Rotation")
        .model(&rot_list)
        .selected(0)
        .build();
    host_group.add(&rot_row);

    let mirror_list = gtk4::StringList::new(&["None", "Horizontal", "Vertical", "Both"]);
    let mirror_row = adw::ComboRow::builder()
        .title("Mirror")
        .model(&mirror_list)
        .selected(0)
        .build();
    host_group.add(&mirror_row);

    let pause_row = adw::SwitchRow::builder()
        .title("Pause Stream (Show Idle Screen)")
        .build();
    host_group.add(&pause_row);
    cam_page.add(&host_group);

    view_stack.add_titled_with_icon(
        &cam_page,
        Some("camera"),
        "Camera",
        "camera-video-symbolic",
    );

    // =========================================================================
    // Page 3: Idle Studio (Animated GIF + Background + Text)
    // =========================================================================
    let idle_page = adw::PreferencesPage::new();
    let initial_scene = ipc_client::get_idle_scene().unwrap_or_else(|_| ipc_client::load_local_idle_scene());
    let idle_cfg = Rc::new(RefCell::new(initial_scene.clone()));
    let sys_font = Rc::new(load_system_font());

    let preview_group = adw::PreferencesGroup::builder()
        .title("Live Idle Preview")
        .description("Shown in Discord / OBS when disconnected or paused (supports animated GIFs!)")
        .build();

    let preview_pic = gtk4::Picture::builder()
        .can_shrink(true)
        .content_fit(gtk4::ContentFit::Contain)
        .height_request(240)
        .build();
    let preview_frame = gtk4::Frame::builder()
        .child(&preview_pic)
        .margin_bottom(8)
        .build();
    preview_group.add(&preview_frame);

    let idle_enable_row = adw::SwitchRow::builder()
        .title("Enable Custom Idle Screen")
        .active(initial_scene.enabled)
        .build();
    preview_group.add(&idle_enable_row);

    let idle_paused_row = adw::SwitchRow::builder()
        .title("Show Custom Idle When Paused")
        .active(initial_scene.show_when_paused)
        .build();
    preview_group.add(&idle_paused_row);
    idle_page.add(&preview_group);

    // Media group
    let media_group = adw::PreferencesGroup::builder()
        .title("GIF / Image Layer")
        .build();
    let media_path_row = adw::ActionRow::builder()
        .title("Media File")
        .subtitle(
            initial_scene
                .media_path
                .as_deref()
                .unwrap_or("None (background + text only)"),
        )
        .build();
    let choose_media_btn = gtk4::Button::builder().label("Choose...").build();
    let clear_media_btn = gtk4::Button::builder().label("Clear").build();
    let media_btns = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(6)
        .valign(gtk4::Align::Center)
        .build();
    media_btns.append(&choose_media_btn);
    media_btns.append(&clear_media_btn);
    media_path_row.add_suffix(&media_btns);
    media_group.add(&media_path_row);

    let fit_list = gtk4::StringList::new(&["Contain", "Cover", "Center"]);
    let fit_row = adw::ComboRow::builder()
        .title("Fit Mode")
        .model(&fit_list)
        .selected(match initial_scene.fit {
            IdleFit::Contain => 0,
            IdleFit::Cover => 1,
            IdleFit::Center => 2,
        })
        .build();
    media_group.add(&fit_row);

    let media_scale = gtk4::Scale::with_range(gtk4::Orientation::Horizontal, 0.2, 1.0, 0.05);
    media_scale.set_value(initial_scene.media_scale as f64);
    media_scale.set_draw_value(true);
    media_scale.set_size_request(200, -1);
    let media_scale_row = adw::ActionRow::builder().title("Media Scale").build();
    media_scale_row.add_suffix(&media_scale);
    media_group.add(&media_scale_row);
    idle_page.add(&media_group);

    // Background group
    let bg_group = adw::PreferencesGroup::builder()
        .title("Background")
        .build();
    let color_dialog = gtk4::ColorDialog::new();
    let bg_top_btn = gtk4::ColorDialogButton::builder()
        .dialog(&color_dialog)
        .rgba(&rgb_to_rgba(initial_scene.bg_color))
        .valign(gtk4::Align::Center)
        .build();
    let bg_top_row = adw::ActionRow::builder().title("Background Color").build();
    bg_top_row.add_suffix(&bg_top_btn);
    bg_group.add(&bg_top_row);

    let grad_switch_row = adw::SwitchRow::builder()
        .title("Vertical Gradient")
        .active(initial_scene.bg_gradient_end.is_some())
        .build();
    bg_group.add(&grad_switch_row);

    let bg_bot_btn = gtk4::ColorDialogButton::builder()
        .dialog(&color_dialog)
        .rgba(&rgb_to_rgba(
            initial_scene.bg_gradient_end.unwrap_or([30, 30, 46]),
        ))
        .valign(gtk4::Align::Center)
        .build();
    let bg_bot_row = adw::ActionRow::builder()
        .title("Gradient Bottom Color")
        .sensitive(initial_scene.bg_gradient_end.is_some())
        .build();
    bg_bot_row.add_suffix(&bg_bot_btn);
    bg_group.add(&bg_bot_row);
    idle_page.add(&bg_group);

    // Text overlay group
    let text_group = adw::PreferencesGroup::builder()
        .title("Text Overlay")
        .build();
    let text_entry_row = adw::EntryRow::builder()
        .title("Overlay Text (use \\n for new line)")
        .text(&initial_scene.text.replace('\n', "\\n"))
        .build();
    text_group.add(&text_entry_row);

    let text_color_btn = gtk4::ColorDialogButton::builder()
        .dialog(&color_dialog)
        .rgba(&rgb_to_rgba(initial_scene.text_color))
        .valign(gtk4::Align::Center)
        .build();
    let text_color_row = adw::ActionRow::builder().title("Text Color").build();
    text_color_row.add_suffix(&text_color_btn);
    text_group.add(&text_color_row);

    let text_size_row = adw::SpinRow::with_range(16.0, 140.0, 2.0);
    text_size_row.set_title("Font Size");
    text_size_row.set_value(initial_scene.text_size as f64);
    text_group.add(&text_size_row);

    let text_pos_list = gtk4::StringList::new(&["Top", "Center", "Bottom"]);
    let text_pos_row = adw::ComboRow::builder()
        .title("Text Position")
        .model(&text_pos_list)
        .selected(match initial_scene.text_position {
            TextPosition::Top => 0,
            TextPosition::Center => 1,
            TextPosition::Bottom => 2,
        })
        .build();
    text_group.add(&text_pos_row);

    let idle_actions = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Horizontal)
        .spacing(8)
        .margin_top(12)
        .build();
    let apply_idle_btn = gtk4::Button::builder()
        .label("Apply & Save to Daemon")
        .css_classes(["suggested-action"])
        .hexpand(true)
        .build();
    let reset_idle_btn = gtk4::Button::builder()
        .label("Reset to Color Bars")
        .hexpand(true)
        .build();
    idle_actions.append(&apply_idle_btn);
    idle_actions.append(&reset_idle_btn);
    text_group.add(&idle_actions);
    idle_page.add(&text_group);

    view_stack.add_titled_with_icon(
        &idle_page,
        Some("idle"),
        "Idle Studio",
        "image-x-generic-symbolic",
    );

    // =========================================================================
    // Idle Studio Live Preview & Animation Loop
    // =========================================================================
    let current_preview: Rc<RefCell<Option<PreviewScene>>> = Rc::new(RefCell::new(None));
    let preview_idx: Rc<RefCell<usize>> = Rc::new(RefCell::new(0));
    let anim_source: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));

    let schedule_next_frame: Rc<RefCell<Option<Rc<dyn Fn()>>>> = Rc::new(RefCell::new(None));
    {
        let cur_p = Rc::clone(&current_preview);
        let idx_p = Rc::clone(&preview_idx);
        let pic = preview_pic.clone();
        let src_holder = Rc::clone(&anim_source);
        let self_ref = Rc::clone(&schedule_next_frame);

        let tick_fn: Rc<dyn Fn()> = Rc::new(move || {
            let delay_opt = {
                let guard = cur_p.borrow();
                if let Some(ref scene) = *guard {
                    if scene.frames.is_empty() {
                        None
                    } else {
                        let mut idx = idx_p.borrow_mut();
                        let cur_i = *idx % scene.frames.len();
                        let (ref tex, delay) = scene.frames[cur_i];
                        pic.set_paintable(Some(tex));
                        *idx = (cur_i + 1) % scene.frames.len();
                        if scene.frames.len() > 1 {
                            Some(delay)
                        } else {
                            None
                        }
                    }
                } else {
                    None
                }
            };
            if let Some(delay) = delay_opt {
                let self_cb = Rc::clone(&self_ref);
                let holder_cb = Rc::clone(&src_holder);
                let id = glib::timeout_add_local_once(delay, move || {
                    *holder_cb.borrow_mut() = None;
                    if let Some(ref f) = *self_cb.borrow() {
                        f();
                    }
                });
                *src_holder.borrow_mut() = Some(id);
            }
        });
        *schedule_next_frame.borrow_mut() = Some(tick_fn);
    }

    let refresh_preview = {
        let cfg_rc = Rc::clone(&idle_cfg);
        let font_rc = Rc::clone(&sys_font);
        let cur_p = Rc::clone(&current_preview);
        let idx_p = Rc::clone(&preview_idx);
        let src_holder = Rc::clone(&anim_source);
        let sched = Rc::clone(&schedule_next_frame);
        let toast_fn = show_toast.clone();

        Rc::new(move || {
            if let Some(old_id) = src_holder.borrow_mut().take() {
                old_id.remove();
            }
            *idx_p.borrow_mut() = 0;
            let cfg = cfg_rc.borrow().clone();
            match render_preview_scene(&cfg, PREVIEW_W, PREVIEW_H, font_rc.as_ref().as_ref()) {
                Ok(scene) => {
                    *cur_p.borrow_mut() = Some(scene);
                    if let Some(ref f) = *sched.borrow() {
                        f();
                    }
                }
                Err(e) => {
                    toast_fn(&format!("Preview error: {e}"));
                }
            }
        })
    };

    refresh_preview();

    // Wire Idle Studio controls
    {
        let cfg_rc = Rc::clone(&idle_cfg);
        let ref_p = Rc::clone(&refresh_preview);
        idle_enable_row.connect_active_notify(move |r| {
            cfg_rc.borrow_mut().enabled = r.is_active();
            ref_p();
        });
    }
    {
        let cfg_rc = Rc::clone(&idle_cfg);
        idle_paused_row.connect_active_notify(move |r| {
            cfg_rc.borrow_mut().show_when_paused = r.is_active();
        });
    }
    {
        let cfg_rc = Rc::clone(&idle_cfg);
        let ref_p = Rc::clone(&refresh_preview);
        fit_row.connect_selected_notify(move |r| {
            cfg_rc.borrow_mut().fit = match r.selected() {
                1 => IdleFit::Cover,
                2 => IdleFit::Center,
                _ => IdleFit::Contain,
            };
            ref_p();
        });
    }
    {
        let cfg_rc = Rc::clone(&idle_cfg);
        let ref_p = Rc::clone(&refresh_preview);
        media_scale.connect_value_changed(move |s| {
            cfg_rc.borrow_mut().media_scale = s.value() as f32;
            ref_p();
        });
    }
    {
        let cfg_rc = Rc::clone(&idle_cfg);
        let ref_p = Rc::clone(&refresh_preview);
        bg_top_btn.connect_rgba_notify(move |b| {
            cfg_rc.borrow_mut().bg_color = rgba_to_rgb(&b.rgba());
            ref_p();
        });
    }
    {
        let cfg_rc = Rc::clone(&idle_cfg);
        let ref_p = Rc::clone(&refresh_preview);
        let bot_row = bg_bot_row.clone();
        let bot_btn = bg_bot_btn.clone();
        grad_switch_row.connect_active_notify(move |r| {
            let on = r.is_active();
            bot_row.set_sensitive(on);
            cfg_rc.borrow_mut().bg_gradient_end = if on {
                Some(rgba_to_rgb(&bot_btn.rgba()))
            } else {
                None
            };
            ref_p();
        });
    }
    {
        let cfg_rc = Rc::clone(&idle_cfg);
        let ref_p = Rc::clone(&refresh_preview);
        let grad_sw = grad_switch_row.clone();
        bg_bot_btn.connect_rgba_notify(move |b| {
            if grad_sw.is_active() {
                cfg_rc.borrow_mut().bg_gradient_end = Some(rgba_to_rgb(&b.rgba()));
                ref_p();
            }
        });
    }
    {
        let cfg_rc = Rc::clone(&idle_cfg);
        let ref_p = Rc::clone(&refresh_preview);
        text_entry_row.connect_changed(move |e| {
            cfg_rc.borrow_mut().text = e.text().to_string().replace("\\n", "\n");
            ref_p();
        });
    }
    {
        let cfg_rc = Rc::clone(&idle_cfg);
        let ref_p = Rc::clone(&refresh_preview);
        text_color_btn.connect_rgba_notify(move |b| {
            cfg_rc.borrow_mut().text_color = rgba_to_rgb(&b.rgba());
            ref_p();
        });
    }
    {
        let cfg_rc = Rc::clone(&idle_cfg);
        let ref_p = Rc::clone(&refresh_preview);
        text_size_row.connect_value_notify(move |s| {
            cfg_rc.borrow_mut().text_size = s.value() as f32;
            ref_p();
        });
    }
    {
        let cfg_rc = Rc::clone(&idle_cfg);
        let ref_p = Rc::clone(&refresh_preview);
        text_pos_row.connect_selected_notify(move |r| {
            cfg_rc.borrow_mut().text_position = match r.selected() {
                0 => TextPosition::Top,
                1 => TextPosition::Center,
                _ => TextPosition::Bottom,
            };
            ref_p();
        });
    }
    {
        let win = window.clone();
        let cfg_rc = Rc::clone(&idle_cfg);
        let ref_p = Rc::clone(&refresh_preview);
        let path_row = media_path_row.clone();
        let en_row = idle_enable_row.clone();
        choose_media_btn.connect_clicked(move |_| {
            let filter = gtk4::FileFilter::new();
            filter.set_name(Some("Images & GIFs"));
            for pat in ["*.gif", "*.png", "*.jpg", "*.jpeg", "*.webp", "*.bmp"] {
                filter.add_pattern(pat);
            }
            let filters = gio::ListStore::new::<gtk4::FileFilter>();
            filters.append(&filter);
            let dialog = gtk4::FileDialog::builder()
                .title("Choose Idle GIF or Image")
                .filters(&filters)
                .build();

            let cfg_cb = Rc::clone(&cfg_rc);
            let ref_cb = Rc::clone(&ref_p);
            let pr_cb = path_row.clone();
            let en_cb = en_row.clone();
            dialog.open(Some(&win), gio::Cancellable::NONE, move |res| {
                if let Ok(file) = res {
                    if let Some(p) = file.path() {
                        let p_str = p.to_string_lossy().into_owned();
                        pr_cb.set_subtitle(&p_str);
                        {
                            let mut c = cfg_cb.borrow_mut();
                            c.media_path = Some(p_str);
                            c.enabled = true;
                        }
                        en_cb.set_active(true);
                        ref_cb();
                    }
                }
            });
        });
    }
    {
        let cfg_rc = Rc::clone(&idle_cfg);
        let ref_p = Rc::clone(&refresh_preview);
        let path_row = media_path_row.clone();
        clear_media_btn.connect_clicked(move |_| {
            cfg_rc.borrow_mut().media_path = None;
            path_row.set_subtitle("None (background + text only)");
            ref_p();
        });
    }
    {
        let cfg_rc = Rc::clone(&idle_cfg);
        let toast_fn = show_toast.clone();
        apply_idle_btn.connect_clicked(move |_| {
            let cfg = cfg_rc.borrow().clone();
            match ipc_client::set_idle_scene(&cfg) {
                Ok(()) => toast_fn("Idle scene applied & saved!"),
                Err(e) => toast_fn(&format!("Failed: {e}")),
            }
        });
    }
    {
        let cfg_rc = Rc::clone(&idle_cfg);
        let ref_p = Rc::clone(&refresh_preview);
        let en_row = idle_enable_row.clone();
        let toast_fn = show_toast.clone();
        reset_idle_btn.connect_clicked(move |_| {
            {
                let mut c = cfg_rc.borrow_mut();
                c.enabled = false;
            }
            en_row.set_active(false);
            ref_p();
            let cfg = cfg_rc.borrow().clone();
            let _ = ipc_client::set_idle_scene(&cfg);
            toast_fn("Reset to default color bars");
        });
    }

    // =========================================================================
    // Wire Connect & Camera Controls
    // =========================================================================
    {
        let b_row = backend_row.clone();
        let v_row = v4l2_row.clone();
        let toast_fn = show_toast.clone();
        start_daemon_btn.connect_clicked(move |_| {
            let backend = match b_row.selected() {
                1 => "v4l2",
                2 => "both",
                _ => "pipewire",
            };
            let v4l2_dev = v_row.text().to_string();
            match ipc_client::spawn_daemon(backend, &v4l2_dev) {
                Ok(()) => toast_fn("Daemon started"),
                Err(e) => toast_fn(&format!("Could not start daemon: {e}")),
            }
        });
    }
    {
        let toast_fn = show_toast.clone();
        stop_daemon_btn.connect_clicked(move |_| match ipc_client::shutdown_daemon() {
            Ok(()) => toast_fn("Daemon stopped"),
            Err(e) => toast_fn(&format!("Stop failed: {e}")),
        });
    }
    {
        let toast_fn = show_toast.clone();
        disconnect_btn.connect_clicked(move |_| match ipc_client::disconnect() {
            Ok(()) => toast_fn("Disconnected phone"),
            Err(e) => toast_fn(&format!("Disconnect failed: {e}")),
        });
    }
    {
        let addr_row = wifi_addr_row.clone();
        let pin_row = wifi_pin_row.clone();
        let toast_fn = show_toast.clone();
        wifi_connect_btn.connect_clicked(move |_| {
            let raw = addr_row.text().trim().to_string();
            let addr = if raw.contains(':') {
                raw
            } else {
                format!("{raw}:4747")
            };
            let pin = pin_row.text().trim().to_string();
            let pin_opt = if pin.is_empty() { None } else { Some(pin) };
            match ipc_client::connect("wifi", Some(addr), pin_opt) {
                Ok(()) => toast_fn("Connected over Wi-Fi!"),
                Err(e) => toast_fn(&format!("Wi-Fi connect failed: {e}")),
            }
        });
    }

    // Async device scan so UI never freezes during mDNS discovery
    {
        let list_box = devices_list_box.clone();
        let toast_fn = show_toast.clone();
        let scan_btn_ref = scan_btn.clone();
        let wifi_addr_for_scan = wifi_addr_row.clone();
        scan_btn.connect_clicked(move |_| {
            scan_btn_ref.set_sensitive(false);
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || {
                let _ = tx.send(ipc_client::list_devices());
            });
            let lb = list_box.clone();
            let tf = toast_fn.clone();
            let sb = scan_btn_ref.clone();
            let war = wifi_addr_for_scan.clone();
            glib::timeout_add_local(Duration::from_millis(80), move || match rx.try_recv() {
                Ok(res) => {
                    sb.set_sensitive(true);
                    while let Some(child) = lb.first_child() {
                        lb.remove(&child);
                    }
                    match res {
                        Ok(devs) if devs.is_empty() => {
                            lb.append(
                                &adw::ActionRow::builder()
                                    .title("No devices found")
                                    .subtitle("Check USB debugging or open the app on Wi-Fi")
                                    .build(),
                            );
                        }
                        Ok(devs) => {
                            for dev in devs {
                                let row = match dev {
                                    DiscoveredDevice::Usb {
                                        serial,
                                        model,
                                        state,
                                    } => {
                                        let r = adw::ActionRow::builder()
                                            .title(model.unwrap_or_else(|| "Android USB".into()))
                                            .subtitle(format!("USB • {serial} ({state})"))
                                            .build();
                                        let btn = gtk4::Button::builder()
                                            .label("Connect")
                                            .css_classes(["suggested-action"])
                                            .valign(gtk4::Align::Center)
                                            .build();
                                        let tf2 = tf.clone();
                                        btn.connect_clicked(move |_| {
                                            match ipc_client::connect("usb", Some(serial.clone()), None) {
                                                Ok(()) => tf2("Connected over USB!"),
                                                Err(e) => tf2(&format!("USB connect failed: {e}")),
                                            }
                                        });
                                        r.add_suffix(&btn);
                                        r
                                    }
                                    DiscoveredDevice::Wifi { name, host, port } => {
                                        let addr = format!("{host}:{port}");
                                        let r = adw::ActionRow::builder()
                                            .title(name)
                                            .subtitle(format!("Wi-Fi • {addr}"))
                                            .build();
                                        let btn = gtk4::Button::builder()
                                            .label("Use IP")
                                            .valign(gtk4::Align::Center)
                                            .build();
                                        let ar = war.clone();
                                        let tf2 = tf.clone();
                                        btn.connect_clicked(move |_| {
                                            ar.set_text(&addr);
                                            tf2("Copied IP below: enter PIN and click Connect Wi-Fi");
                                        });
                                        r.add_suffix(&btn);
                                        r
                                    }
                                };
                                lb.append(&row);
                            }
                        }
                        Err(e) => {
                            lb.append(
                                &adw::ActionRow::builder()
                                    .title("Daemon not running")
                                    .subtitle(e.to_string())
                                    .build(),
                            );
                        }
                    }
                    glib::ControlFlow::Break
                }
                Err(mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
                Err(mpsc::TryRecvError::Disconnected) => {
                    sb.set_sensitive(true);
                    glib::ControlFlow::Break
                }
            });
        });
    }

    // Camera controls wiring
    let syncing_cam_ui = Rc::new(RefCell::new(false));
    {
        let cams_rc = Rc::clone(&known_cameras);
        let sync_flag = Rc::clone(&syncing_cam_ui);
        let toast_fn = show_toast.clone();
        lens_row.connect_selected_notify(move |r| {
            if *sync_flag.borrow() {
                return;
            }
            let cams = cams_rc.borrow();
            if let Some(cam) = cams.get(r.selected() as usize) {
                if let Err(e) = ipc_client::send_control(ControlCommand::SwitchCamera {
                    camera_id: cam.id.clone(),
                }) {
                    toast_fn(&format!("Switch camera failed: {e}"));
                }
            }
        });
    }
    {
        let r_row = res_row.clone();
        let f_row = fps_row.clone();
        let toast_fn = show_toast.clone();
        apply_video_btn.connect_clicked(move |_| {
            let (width, height) = match r_row.selected() {
                0 => (640, 480),
                2 => (1920, 1080),
                _ => (1280, 720),
            };
            let fps = match f_row.selected() {
                0 => 15,
                1 => 24,
                _ => 30,
            };
            match ipc_client::send_control(ControlCommand::SetVideo {
                width,
                height,
                fps,
                bitrate_bps: None,
            }) {
                Ok(()) => toast_fn(&format!("Applied {width}x{height} @ {fps} fps")),
                Err(e) => toast_fn(&format!("Set video failed: {e}")),
            }
        });
    }
    {
        let sync_flag = Rc::clone(&syncing_cam_ui);
        zoom_scale.connect_value_changed(move |s| {
            if *sync_flag.borrow() {
                return;
            }
            let _ = ipc_client::send_control(ControlCommand::SetZoom {
                ratio: s.value() as f32,
            });
        });
    }
    {
        let sync_flag = Rc::clone(&syncing_cam_ui);
        ev_scale.connect_value_changed(move |s| {
            if *sync_flag.borrow() {
                return;
            }
            let _ = ipc_client::send_control(ControlCommand::SetExposure {
                ev_index: s.value().round() as i32,
            });
        });
    }
    {
        let sync_flag = Rc::clone(&syncing_cam_ui);
        torch_row.connect_active_notify(move |r| {
            if *sync_flag.borrow() {
                return;
            }
            let _ = ipc_client::send_control(ControlCommand::SetTorch {
                enabled: r.is_active(),
            });
        });
    }
    {
        let sync_flag = Rc::clone(&syncing_cam_ui);
        let f_scale = focus_scale.clone();
        manual_focus_row.connect_active_notify(move |r| {
            let manual = r.is_active();
            f_scale.set_sensitive(manual);
            if *sync_flag.borrow() {
                return;
            }
            let _ = ipc_client::send_control(ControlCommand::SetFocus {
                mode: if manual {
                    FocusMode::Manual
                } else {
                    FocusMode::Auto
                },
                distance: Some(f_scale.value() as f32),
            });
        });
    }
    {
        let sync_flag = Rc::clone(&syncing_cam_ui);
        let mf_row = manual_focus_row.clone();
        focus_scale.connect_value_changed(move |s| {
            if *sync_flag.borrow() || !mf_row.is_active() {
                return;
            }
            let _ = ipc_client::send_control(ControlCommand::SetFocus {
                mode: FocusMode::Manual,
                distance: Some(s.value() as f32),
            });
        });
    }
    {
        let sync_flag = Rc::clone(&syncing_cam_ui);
        rot_row.connect_selected_notify(move |r| {
            if *sync_flag.borrow() {
                return;
            }
            let degrees = match r.selected() {
                1 => 90,
                2 => 180,
                3 => 270,
                _ => 0,
            };
            let _ = ipc_client::send_control(ControlCommand::SetRotation { degrees });
        });
    }
    {
        let sync_flag = Rc::clone(&syncing_cam_ui);
        mirror_row.connect_selected_notify(move |r| {
            if *sync_flag.borrow() {
                return;
            }
            let mode = match r.selected() {
                1 => MirrorMode::Horizontal,
                2 => MirrorMode::Vertical,
                3 => MirrorMode::Both,
                _ => MirrorMode::None,
            };
            let _ = ipc_client::send_control(ControlCommand::SetMirror { mode });
        });
    }
    {
        let sync_flag = Rc::clone(&syncing_cam_ui);
        pause_row.connect_active_notify(move |r| {
            if *sync_flag.borrow() {
                return;
            }
            let _ = ipc_client::send_control(ControlCommand::SetPaused {
                paused: r.is_active(),
            });
        });
    }

    // Periodic 1s status poll
    {
        let st_row = status_row.clone();
        let cams_rc = Rc::clone(&known_cameras);
        let l_list = lens_list.clone();
        let l_row = lens_row.clone();
        let sync_flag = Rc::clone(&syncing_cam_ui);
        let last_cap_sig: Rc<RefCell<String>> = Rc::new(RefCell::new(String::new()));

        glib::timeout_add_local(Duration::from_secs(1), move || {
            match ipc_client::get_status() {
                Ok(st) => {
                    if st.connected {
                        let dev = st.device_name.as_deref().unwrap_or("Phone");
                        let bat = st
                            .battery_pct
                            .map(|b| format!(" | {b}% bat"))
                            .unwrap_or_default();
                        st_row.set_title(&format!("Connected: {dev}"));
                        st_row.set_subtitle(&format!(
                            "{} • {}x{} @ {:.1} fps ({} kbps){bat}",
                            st.backend, st.width, st.height, st.fps, st.bitrate_kbps
                        ));
                    } else {
                        st_row.set_title("Daemon running (Idle)");
                        st_row.set_subtitle(&format!(
                            "Backend: {} • {}x{} • Waiting for phone",
                            st.backend, st.width, st.height
                        ));
                    }

                    if let Some(caps) = st.capabilities {
                        let sig = format!(
                            "{}:{}",
                            caps.cameras.len(),
                            caps.active_camera_id
                        );
                        if *last_cap_sig.borrow() != sig {
                            *last_cap_sig.borrow_mut() = sig;
                            *sync_flag.borrow_mut() = true;
                            while l_list.n_items() > 0 {
                                l_list.remove(0);
                            }
                            let mut active_idx = 0u32;
                            for (i, cam) in caps.cameras.iter().enumerate() {
                                let label = format!(
                                    "{} ({:?}{})",
                                    cam.id,
                                    cam.facing,
                                    if cam.has_flash { ", flash" } else { "" }
                                );
                                l_list.append(&label);
                                if cam.id == caps.active_camera_id {
                                    active_idx = i as u32;
                                }
                            }
                            l_row.set_selected(active_idx);
                            *cams_rc.borrow_mut() = caps.cameras;
                            *sync_flag.borrow_mut() = false;
                        }
                    }
                }
                Err(_) => {
                    st_row.set_title("Daemon not running");
                    st_row.set_subtitle("Click \"Start Daemon\" below to begin");
                }
            }
            glib::ControlFlow::Continue
        });
    }

    window.present();
}

fn rgb_to_rgba(rgb: [u8; 3]) -> gdk::RGBA {
    gdk::RGBA::new(
        rgb[0] as f32 / 255.0,
        rgb[1] as f32 / 255.0,
        rgb[2] as f32 / 255.0,
        1.0,
    )
}

fn rgba_to_rgb(rgba: &gdk::RGBA) -> [u8; 3] {
    [
        (rgba.red().clamp(0.0, 1.0) * 255.0).round() as u8,
        (rgba.green().clamp(0.0, 1.0) * 255.0).round() as u8,
        (rgba.blue().clamp(0.0, 1.0) * 255.0).round() as u8,
    ]
}

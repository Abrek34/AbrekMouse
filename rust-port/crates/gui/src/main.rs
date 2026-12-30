use gtk4::prelude::*;
use gtk4::{
    Application, ApplicationWindow, Box as GtkBox, Button, CheckButton, ComboBoxText, DrawingArea, Grid,
    Label, Orientation, ScrolledWindow, SpinButton, MessageDialog, DialogFlags, MessageType, ButtonsType,
};
use rawaccel_core::config::{
    find_config_path, load_config, save_config, validate_accel_args, AccelArgs, AccelMode,
    AppConfig,
};
use rawaccel_core::presets;
use std::cell::RefCell;
use std::rc::Rc;
use std::io::{BufReader, Write};
use std::os::unix::net::UnixStream;

fn save_config_maybe_pkexec(cfg: &AppConfig, path: &std::path::Path) -> Result<(), String> {
    if path.starts_with("/etc") {
        let tmp = format!("/tmp/rawaccel-settings-{}.json", std::process::id());
        save_config(cfg, std::path::Path::new(&tmp)).map_err(|e| e.to_string())?;
        let cmd = format!("install -Dm644 '{}' '{}'", tmp, path.display());
        let out = std::process::Command::new("pkexec").arg("bash").arg("-lc").arg(&cmd).output().map_err(|e| e.to_string())?;
        let _ = std::fs::remove_file(&tmp);
        if out.status.success() { Ok(()) } else {
            let mut s = String::new(); s.push_str(&String::from_utf8_lossy(&out.stdout)); s.push_str(&String::from_utf8_lossy(&out.stderr));
            Err(s)
        }
    } else {
        save_config(cfg, path).map_err(|e| e.to_string())
    }
}

fn daemon_cmd(cmd: &str) -> Result<String, String> {
    let candidates = [
        std::env::var("XDG_RUNTIME_DIR").ok().map(|rt| std::path::PathBuf::from(rt).join("rawaccel-rust.sock")),
        Some(std::path::PathBuf::from("/tmp/rawaccel-rust.sock")),
    ];
    let mut last_err = String::new();
    for p in candidates.into_iter().flatten() {
        match UnixStream::connect(&p) {
            Ok(mut stream) => {
                stream.write_all(format!("{cmd}\n").as_bytes()).map_err(|e| e.to_string())?;
                let mut reader = BufReader::new(stream);
                let mut out = String::new();
                use std::io::Read;
                reader.read_to_string(&mut out).map_err(|e| e.to_string())?;
                return Ok(out.trim_end().to_string());
            }
            Err(e) => last_err = format!("{}: {e}", p.display()),
        }
    }
    Err(format!("socket: {last_err}"))
}

fn ui_button(label: &str) -> Button {
    let b = Button::with_label(label);
    b.add_css_class("btn");
    b
}

fn show_help(parent: &ApplicationWindow, title: &str, text: &str) {
    let d = MessageDialog::new(Some(parent), DialogFlags::MODAL, MessageType::Info, ButtonsType::Ok, text);
    d.set_title(Some(title));
    d.connect_response(|d, _| d.close());
    d.show();
}

fn help_btn(parent: &ApplicationWindow, title: &str, text: &str) -> Button {
    let b = ui_button("?");
    b.add_css_class("help-btn");
    b.set_valign(gtk4::Align::Center);
    b.set_tooltip_text(Some(title));
    let p = parent.clone();
    let t = title.to_string();
    let m = text.to_string();
    b.connect_clicked(move |_| show_help(&p, &t, &m));
    b
}

fn main() {
    let app = Application::builder()
        .application_id("io.github.rawaccel.rustmouse")
        .build();
    app.connect_activate(build_ui);
    app.run();
}

fn mode_to_str(m: AccelMode) -> &'static str {
    match m {
        AccelMode::Noaccel => "noaccel",
        AccelMode::Classic => "classic",
        AccelMode::Power => "power",
        AccelMode::Natural => "natural",
        AccelMode::Synchronous => "synchronous",
        AccelMode::Jump => "jump",
        AccelMode::Lookup => "lookup",
    }
}
fn parse_mode_str(v: &str) -> Result<rawaccel_core::config::AccelMode, ()> {
    use rawaccel_core::config::AccelMode::*;
    Ok(match v.trim().to_ascii_lowercase().as_str() {
        "classic" => Classic,
        "power" => Power,
        "noaccel" | "none" | "off" | "kapalı" => Noaccel,
        "natural" => Natural,
        "synchronous" | "sync" => Synchronous,
        "jump" => Jump,
        "lookup" | "lut" => Lookup,
        _ => return Err(()),
    })
}

fn parse_f32_array(values: &[serde_json::Value]) -> Result<Vec<f32>, String> {
    let mut out = Vec::with_capacity(values.len());
    for (i, item) in values.iter().enumerate() {
        let n = item
            .as_f64()
            .filter(|n| n.is_finite())
            .ok_or_else(|| format!("LUT değeri #{i} sonlu bir sayı değil"))?;
        let f = n as f32;
        if !f.is_finite() {
            return Err(format!("LUT değeri #{i} float aralığının dışında"));
        }
        out.push(f);
    }
    Ok(out)
}

fn parse_lut_json(v: &serde_json::Value) -> Result<(Vec<f32>, i32), String> {
    let (data, len) = if let Some(obj) = v.as_object() {
        let arr = obj
            .get("data")
            .and_then(|d| d.as_array())
            .ok_or_else(|| "JSON içinde 'data' dizisi yok".to_string())?;
        let data = parse_f32_array(arr)?;
        let len = if let Some(lv) = obj.get("length") {
            let n = lv
                .as_i64()
                .ok_or_else(|| "'length' bir tam sayı olmalı".to_string())?;
            i32::try_from(n).map_err(|_| "'length' 32-bit aralığının dışında".to_string())?
        } else {
            i32::try_from(data.len()).map_err(|_| "LUT çok büyük".to_string())?
        };
        (data, len)
    } else if let Some(arr) = v.as_array() {
        let data = parse_f32_array(arr)?;
        let len = i32::try_from(data.len()).map_err(|_| "LUT çok büyük".to_string())?;
        (data, len)
    } else {
        return Err("LUT JSON'u bir dizi ya da {data,length} nesnesi olmalı".to_string());
    };

    let check = AccelArgs {
        mode: AccelMode::Lookup,
        length: len,
        data: data.clone(),
        ..AccelArgs::default()
    };
    let errors = validate_accel_args(&check);
    if !errors.is_empty() {
        return Err(errors.join("; "));
    }
    Ok((data, len))
}

const ALL_REPORT_RATES_HZ: [u32; 7] = [125, 250, 500, 1000, 2000, 4000, 8000];

fn populate_rate_combo(combo: &ComboBoxText, rates: &[u32], selected_hz: Option<u32>) {
    let mut values: Vec<u32> = rates.iter().copied().filter(|&hz| ALL_REPORT_RATES_HZ.contains(&hz)).collect();
    if values.is_empty() {
        values = ALL_REPORT_RATES_HZ.to_vec();
    }
    values.sort_unstable();
    values.dedup();
    let current = combo.active_id().and_then(|s| s.parse::<u32>().ok());
    let chosen = selected_hz
        .filter(|hz| values.contains(hz))
        .or_else(|| current.filter(|hz| values.contains(hz)))
        .or_else(|| if values.contains(&1000) { Some(1000) } else { values.first().copied() });
    combo.remove_all();
    for hz in &values {
        combo.append(Some(&hz.to_string()), &format!("{hz} Hz"));
    }
    if let Some(hz) = chosen {
        combo.set_active_id(Some(&hz.to_string()));
    }
}

fn update_rate_combo_from_status(combo: &ComboBoxText, selected_path: &str, status: &str) {
    fn parse_line(line: &str) -> Option<(String, Option<u32>, Vec<u32>)> {
        let path = line.strip_prefix("path=")?.split_whitespace().next()?.to_string();
        let current_hz = line.find("rate_hz=").and_then(|pos| {
            let rest = &line[pos + "rate_hz=".len()..];
            let token = rest.split_whitespace().next()?;
            token.strip_prefix("Some(")?.strip_suffix(')')?.parse::<u32>().ok()
        });
        let supported = line.find("rate_supported_hz=").map(|pos| {
            let rest = &line[pos + "rate_supported_hz=".len()..];
            let list = rest.split(']').next().unwrap_or("").trim_start_matches('[');
            list.split(',')
                .filter_map(|s| s.trim().parse::<u32>().ok())
                .collect::<Vec<u32>>()
        }).unwrap_or_default();
        Some((path, current_hz, supported))
    }

    let mut chosen: Option<(Option<u32>, Vec<u32>)> = None;
    let mut fallback: Option<(Option<u32>, Vec<u32>)> = None;
    for line in status.lines() {
        let Some((path, current_hz, supported)) = parse_line(line) else { continue; };
        if path == selected_path && (current_hz.is_some() || !supported.is_empty()) {
            chosen = Some((current_hz, supported));
            break;
        }
        if fallback.is_none() && (current_hz.is_some() || !supported.is_empty()) {
            fallback = Some((current_hz, supported));
        }
    }
    if let Some((current_hz, supported)) = chosen.or(fallback) {
        populate_rate_combo(combo, &supported, current_hz);
    }
}

fn make_card(title: &str) -> (GtkBox, GtkBox) {
    let card = GtkBox::new(Orientation::Vertical, 10);
    card.add_css_class("card");
    let heading = Label::new(Some(title));
    heading.set_xalign(0.0);
    heading.add_css_class("card-title");
    card.append(&heading);
    let body = GtkBox::new(Orientation::Vertical, 10);
    body.set_hexpand(true);
    card.append(&body);
    (card, body)
}

fn build_ui(app: &Application) {
    let provider = gtk4::CssProvider::new();
    provider.load_from_data(r#"
        window.background { background-color: #12141a; }
        window { color: #e8ecf3; }
        headerbar {
            background-color: #171a22;
            border-bottom: 1px solid rgba(255, 255, 255, 0.07);
            min-height: 46px;
        }
        .title { font-size: 17px; font-weight: 800; color: #f3f5f9; }
        .badge {
            background-color: rgba(96, 165, 250, 0.16);
            color: #7db7ff;
            border: 1px solid rgba(96, 165, 250, 0.35);
            border-radius: 999px;
            padding: 2px 10px;
            font-size: 11px;
            font-weight: 700;
        }
        .hero-title { font-size: 27px; font-weight: 800; color: #f3f5f9; }
        .hero-subtitle { font-size: 13px; color: #98a2b3; }
        .config-chip {
            background-color: rgba(255, 255, 255, 0.035);
            border: 1px solid rgba(255, 255, 255, 0.08);
            border-radius: 10px;
            padding: 8px 12px;
        }
        .config-label {
            font-size: 10px;
            font-weight: 700;
            color: #7f8a9c;
        }
        .config-path { font-size: 12px; color: #aeb7c6; }
        .card {
            background-color: #1a1e27;
            border: 1px solid rgba(255, 255, 255, 0.075);
            border-radius: 14px;
            padding: 16px;
        }
        .card-title { font-size: 15px; font-weight: 700; color: #f1f4f9; }
        .section-title { font-size: 13px; font-weight: 700; color: #cbd3df; }
        .hint { font-size: 12px; color: #8b95a7; }
        .field-label { font-size: 13px; color: #c5cddb; }
        .status {
            padding: 10px 14px;
            border-radius: 10px;
            background-color: rgba(96, 165, 250, 0.10);
            border: 1px solid rgba(96, 165, 250, 0.22);
            color: #d7e6ff;
            font-weight: 600;
            font-size: 13px;
        }
        .status-line { font-size: 13px; color: #c9d2df; }
        .output-panel {
            background-color: #0e1116;
            border: 1px solid rgba(255, 255, 255, 0.08);
            border-radius: 10px;
            padding: 10px 12px;
        }
        .output-text {
            font-family: monospace;
            font-size: 12px;
            color: #b9c6d8;
        }
        .btn { border-radius: 8px; padding: 6px 12px; font-size: 13px; }
        .help-btn {
            min-width: 20px;
            min-height: 20px;
            padding: 0;
            border-radius: 999px;
            font-size: 11px;
            font-weight: 700;
        }
        entry, spinbutton, combobox { border-radius: 8px; }
        paned > separator { background-color: transparent; min-width: 14px; }
    "#);
    if let Some(display) = gtk4::gdk::Display::default() {
        gtk4::style_context_add_provider_for_display(&display, &provider, gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION);
    }

    let window = ApplicationWindow::builder()
        .application(app)
        .title("RawAccel - Rust Mouse")
        .default_width(1280)
        .default_height(820)
        .build();
    let hb = gtk4::HeaderBar::new();
    let hb_title_box = GtkBox::new(Orientation::Horizontal, 8);
    let hb_title = Label::new(Some("RawAccel"));
    hb_title.add_css_class("title");
    let hb_badge = Label::new(Some("Rust Port"));
    hb_badge.add_css_class("badge");
    hb_title_box.append(&hb_title);
    hb_title_box.append(&hb_badge);
    hb.set_title_widget(Some(&hb_title_box));
    window.set_titlebar(Some(&hb));

    let root = GtkBox::new(Orientation::Vertical, 16);
    root.set_margin_top(20); root.set_margin_bottom(22); root.set_margin_start(22); root.set_margin_end(22);

    let path = {
        let p = find_config_path();
        if p.exists() { p } else {
            let home = std::env::var("HOME").unwrap_or_else(|_| "/home/a".into());
            let p = std::path::PathBuf::from(home).join(".config/rawaccel/settings.json");
            let _ = std::fs::create_dir_all(p.parent().unwrap());
            let _ = save_config(&AppConfig::default(), &p);
            p
        }
    };
    let cfg = Rc::new(RefCell::new(load_config(&path).unwrap_or_default()));

    // Hero
    let hero = GtkBox::new(Orientation::Horizontal, 16);
    let hero_text = GtkBox::new(Orientation::Vertical, 3);
    let title = Label::new(Some("RawAccel"));
    title.set_halign(gtk4::Align::Start);
    title.add_css_class("hero-title");
    let subtitle = Label::new(Some("Hızlı ayar, net durum göstergesi, evdev/uinput tabanlı Linux daemon"));
    subtitle.set_halign(gtk4::Align::Start);
    subtitle.add_css_class("hero-subtitle");
    hero_text.append(&title);
    hero_text.append(&subtitle);
    hero_text.set_hexpand(true);
    hero.append(&hero_text);
    let config_chip = GtkBox::new(Orientation::Vertical, 1);
    config_chip.add_css_class("config-chip");
    config_chip.set_halign(gtk4::Align::End);
    config_chip.set_valign(gtk4::Align::Center);
    let config_label = Label::new(Some("YAPILANDIRMA DOSYASI"));
    config_label.set_xalign(1.0);
    config_label.add_css_class("config-label");
    let info = Label::new(Some(&path.display().to_string()));
    info.set_xalign(1.0);
    info.set_justify(gtk4::Justification::Right);
    info.set_wrap(true);
    info.set_max_width_chars(42);
    info.add_css_class("config-path");
    info.set_tooltip_text(Some(&path.display().to_string()));
    config_chip.append(&config_label);
    config_chip.append(&info);
    hero.append(&config_chip);
    root.append(&hero);

    // Profile card
    let (profile_card, profile_body) = make_card("Profil ve Cihaz");
    let profile_row = GtkBox::new(Orientation::Horizontal, 8);
    let profile_lbl = Label::new(Some("Profil"));
    profile_lbl.add_css_class("field-label");
    profile_row.append(&profile_lbl);
    let profile_combo = ComboBoxText::new();
    profile_combo.set_hexpand(true);
    profile_row.append(&profile_combo);
    let profile_name_entry = gtk4::Entry::builder().placeholder_text("Yeni profil adı").width_chars(14).build();
    profile_row.append(&profile_name_entry);
    let btn_rename_profile = ui_button("Adlandır");
    let btn_copy_profile = ui_button("Kopyala");
    let btn_delete_profile = ui_button("Sil");
    btn_delete_profile.add_css_class("destructive-action");
    profile_row.append(&btn_rename_profile);
    profile_row.append(&btn_copy_profile);
    profile_row.append(&btn_delete_profile);
    profile_body.append(&profile_row);

    let profile_actions = GtkBox::new(Orientation::Horizontal, 8);
    let btn_apply = ui_button("Ayarları Uygula");
    btn_apply.add_css_class("suggested-action");
    let btn_save = ui_button("Kaydet");
    let btn_reload = ui_button("Yükle");
    let btn_new_preset = ui_button("Preset Ekle (natural)");
    let btn_start_daemon = ui_button("Daemon Başlat (pkexec)");
    profile_actions.append(&btn_apply);
    profile_actions.append(&btn_save);
    profile_actions.append(&btn_reload);
    profile_actions.append(&btn_new_preset);
    let actions_spacer = GtkBox::new(Orientation::Horizontal, 0);
    actions_spacer.set_hexpand(true);
    profile_actions.append(&actions_spacer);
    profile_actions.append(&btn_start_daemon);
    profile_body.append(&profile_actions);

    let dev_row = GtkBox::new(Orientation::Horizontal, 8);
    let dev_lbl = Label::new(Some("Cihaz eşleşmesi (ad/id)"));
    dev_lbl.add_css_class("field-label");
    dev_row.append(&dev_lbl);
    let device_match_entry = gtk4::Entry::builder().placeholder_text("örn. Logitech (boş = aktif profil)").hexpand(true).build();
    dev_row.append(&device_match_entry);
    dev_row.append(&help_btn(&window, "Cihaz eşleşme", "Bu profilin hangi mouse için kullanılacağını belirler. Mouse adı/id içinde bu yazı geçerse bu profil seçilir. Boş bırakırsan aktif profil kullanılır.\nÇocuk anlatımı: Bu ayar hangi mouse'a ait?"));
    profile_body.append(&dev_row);
    root.append(&profile_card);

    let status = Label::new(Some("Hazır"));
    status.set_xalign(0.0);
    status.set_wrap(true);
    status.add_css_class("status");
    root.append(&status);

    let left = GtkBox::new(Orientation::Vertical, 14);
    let right = GtkBox::new(Orientation::Vertical, 14);
    left.set_hexpand(true); right.set_hexpand(true);
    left.set_size_request(560, -1); right.set_size_request(420, -1);
    let main_paned = gtk4::Paned::new(Orientation::Horizontal);
    main_paned.set_start_child(Some(&left));
    main_paned.set_end_child(Some(&right));
    main_paned.set_position(720);
    main_paned.set_resize_start_child(true);
    main_paned.set_resize_end_child(true);
    main_paned.set_shrink_start_child(false);
    main_paned.set_shrink_end_child(false);
    main_paned.set_wide_handle(true);
    main_paned.set_vexpand(true);
    root.append(&main_paned);

    // Shared grid helpers
    fn add_row<W: IsA<gtk4::Widget>>(grid: &Grid, row: i32, label: &str, widget: &W, help: &str, win: &ApplicationWindow) {
        let l = Label::new(Some(label));
        l.set_xalign(0.0);
        l.add_css_class("field-label");
        grid.attach(&l, 0, row, 1, 1);
        widget.set_hexpand(true);
        grid.attach(widget, 1, row, 1, 1);
        grid.attach(&help_btn(win, label, help), 2, row, 1, 1);
    }
    fn disable_scroll_spin(s: &SpinButton) {
        let c = gtk4::EventControllerScroll::new(gtk4::EventControllerScrollFlags::BOTH_AXES);
        c.connect_scroll(|_, _, _| gtk4::glib::Propagation::Stop);
        s.add_controller(c);
    }
    fn add_spin(grid: &Grid, row: i32, label: &str, min: f64, max: f64, step: f64, value: f64, digits: u32, help: &str, win: &ApplicationWindow) -> SpinButton {
        let s = SpinButton::with_range(min, max, step); s.set_digits(digits); s.set_value(value);
        disable_scroll_spin(&s);
        add_row(grid, row, label, &s, help, win);
        s
    }

    // Basic settings card
    let grid = Grid::builder().row_spacing(9).column_spacing(12).build();
    grid.set_hexpand(true);
    let mut row = 0i32;

    let raw_passthrough = CheckButton::with_label("Açık (ivmeyi tamamen kapat)");
    add_row(&grid, row, "İvme Kapalı (Raw Passthrough)", &raw_passthrough,
        "Bu açıkken mouse hareketi hiç değiştirilmez. Yani program mouse'u olduğu gibi geçirir. İvme/ayarlar uygulanmaz. Çocuk anlatımı: Mouse'un hızına hiç karışma.", &window);
    row += 1;

    let mode_combo = ComboBoxText::new();
    mode_combo.append(Some("noaccel"), "noaccel (kapalı)");
    mode_combo.append(Some("classic"), "classic");
    mode_combo.append(Some("power"), "power");
    mode_combo.append(Some("natural"), "natural");
    mode_combo.append(Some("jump"), "jump");
    mode_combo.append(Some("synchronous"), "synchronous");
    mode_combo.append(Some("lookup"), "lookup (tablo)");
    add_row(&grid, row, "Mod", &mode_combo,
        "Hangi ivme türünü kullanacağını seçer.\n- noaccel: İvme yok.\n- classic: Klasik ivme.\n- power: Power ivmesi.\n- natural/jump/synchronous: RawAccel ileri modları.\n- lookup: tablo tabanlı eğri (JSON’dan).\nÇocuk anlatımı: Mouse hızlı gidince nasıl hızlanacağını seçen kural.", &window);
    row += 1;

    let output_dpi = add_spin(&grid, row, "Output DPI", 1.0, 100000.0, 50.0, 1000.0, 2,
        "Çıkış DPI değeri. Mouse'un temel hassasiyet ölçeğidir. Yüksek olursa genel hareket daha hızlı hissedilebilir.\nÇocuk anlatımı: Mouse'un genel hız ayarı.", &window); row+=1;

    let rotation = add_spin(&grid, row, "Rotation (derece)", -360.0, 360.0, 1.0, 0.0, 2,
        "Mouse hareketini döndürür. Örn 10 derece sağa yatırır.\nÇocuk anlatımı: Mouse yönünü hafif çevirir.", &window); row+=1;
    let snap = add_spin(&grid, row, "Snap (derece)", 0.0, 45.0, 1.0, 0.0, 2,
        "Çok küçük açılı hareketleri yatay/dikey yöne yapıştırır.\nÇocuk anlatımı: Çizgiyi düz tutmaya yardım eder.", &window); row+=1;

    let limit = add_spin(&grid, row, "Limit", 0.0, 100.0, 0.05, 1.5, 3,
        "İvmenin ulaşabileceği üst sınır (kazanç limiti). Mouse çok hızlı olsa bile bunun üstüne çıkmaz.\nÇocuk anlatımı: Hızlanmanın tavanı.", &window); row+=1;
    let offset = add_spin(&grid, row, "Input Offset", 0.0, 500.0, 0.1, 0.0, 2,
        "Bu hızdan önce ivme başlamaz. Küçük/yavaş hareketlerde ivme yok gibi davranır.\nÇocuk anlatımı: Şu kadar hızlı hareket edene kadar ivme uyusun.", &window); row+=1;
    let output_offset = add_spin(&grid, row, "Output Offset", 0.0, 100.0, 0.1, 0.0, 2,
        "İvme başladıktan sonra çıkışa eklenen temel değer.\nÇocuk anlatımı: İvme başlayınca ek başlangıç itişi.", &window); row+=1;

    let gain = CheckButton::with_label("Açık (önerilen)");
    add_row(&grid, row, "Gain Mode", &gain,
        "Gain açıkken ivme daha yumuşak/modern şekilde hesaplanır (RawAccel gain modu). Kapalıysa legacy davranış.\nÇocuk anlatımı: Daha düzgün çalışan hesaplama açık olsun mu?", &window); row+=1;

    let y_same = CheckButton::with_label("Açık (X ile aynı)");
    y_same.set_active(true);
    add_row(&grid, row, "Y ekseni X ile aynı", &y_same,
        "Açıkken Y ekseni X ile aynı ayarları kullanır. Kapalıysa aşağıdaki Y alanları kullanılır.\nÇocuk anlatımı: Yukarı-aşağı hareket sağ-sol ile aynı olsun mu?", &window); row+=1;

    let speed_min = add_spin(&grid, row, "Speed Min", 0.0, 100000.0, 1.0, 0.0, 2,
        "Çıkış hızı bunun altına düşerse yükseltilir.\nÇocuk anlatımı: Çok yavaş çıkmasın.", &window); row+=1;
    let speed_max = add_spin(&grid, row, "Speed Max", 0.0, 100000.0, 1.0, 0.0, 2,
        "Çıkış hızı bunun üstüne çıkarsa kısılır. 0 = kapalı.\nÇocuk anlatımı: Çok uçmasın.", &window);

    let (base_card, base_body) = make_card("Temel Ayarlar");
    base_body.append(&grid);
    left.append(&base_card);

    // Classic
    let (classic_box, classic_body) = make_card("Classic Ayarları");
    let classic_grid = Grid::builder().row_spacing(9).column_spacing(12).build();
    classic_grid.set_hexpand(true);
    let accel = add_spin(&classic_grid, 0, "Acceleration (classic)", 0.0, 20.0, 0.001, 0.005, 4,
        "Classic modda ivmenin ne kadar güçlü olduğunu belirler. Değer büyüdükçe hızlı hareketlerde daha çok hız artar.\nÇocuk anlatımı: Mouse'u hızlı çekince ne kadar ekstra hızlanacağı (sadece Classic).", &window);
    let exponent = add_spin(&classic_grid, 1, "Exponent (classic)", 0.01, 10.0, 0.01, 2.0, 3,
        "Classic modda eğrinin şeklini değiştirir. 2 yaygın değerdir. Büyük değer hızlı hareketleri daha çok etkiler.\nÇocuk anlatımı: Hızlanmanın şekli (sadece Classic).", &window);
    classic_body.append(&classic_grid);
    left.append(&classic_box);

    // Power
    let (power_box, power_body) = make_card("Power Ayarları");
    let power_grid = Grid::builder().row_spacing(9).column_spacing(12).build();
    power_grid.set_hexpand(true);
    let scale = add_spin(&power_grid, 0, "Scale (power)", 0.01, 100.0, 0.01, 1.0, 3,
        "Power modunda eğrinin ölçeğini ayarlar.\nÇocuk anlatımı: Power modunun güç düğmesi.", &window);
    let power_exp = add_spin(&power_grid, 1, "Exponent (power)", 0.0001, 5.0, 0.001, 0.05, 4,
        "Power modunda eğrinin ne kadar sert büyüdüğünü ayarlar.\nÇocuk anlatımı: Power modunda hızlanma ne kadar keskin olsun.", &window);
    power_body.append(&power_grid);
    left.append(&power_box);

    // Advanced + LUT
    let (adv_box, adv_body) = make_card("Gelişmiş Mod Ayarları (natural / jump / synchronous)");
    let adv_grid = Grid::builder().row_spacing(9).column_spacing(12).build();
    adv_grid.set_hexpand(true);
    let decay_rate = add_spin(&adv_grid, 0, "Decay Rate", 0.0, 10.0, 0.001, 0.1, 4,
        "Natural/Synchronous modlarında ivmenin toparlanma hızını etkiler.\nÇocuk anlatımı: Hızlanma ne kadar çabuk normalleşsin.", &window);
    let gamma = add_spin(&adv_grid, 1, "Gamma", 0.0, 10.0, 0.01, 1.0, 3,
        "Natural/Synchronous eğri şekli parametresi.\nÇocuk anlatımı: Eğrinin şekli.", &window);
    let motivity = add_spin(&adv_grid, 2, "Motivity", 0.0, 10.0, 0.01, 1.5, 3,
        "Natural/Synchronous modlarında hızlanma gücü.\nÇocuk anlatımı: Ne kadar hızlansın.", &window);
    let smooth = add_spin(&adv_grid, 3, "Smooth", 0.0, 1.0, 0.01, 0.5, 3,
        "Jump/Synchronous geçiş yumuşatma değeri.\nÇocuk anlatımı: Geçiş yumuşak mı sert mi.", &window);
    let sync_speed = add_spin(&adv_grid, 4, "Sync Speed", 0.0, 100.0, 0.1, 5.0, 2,
        "Synchronous modunda hedef hız.\nÇocuk anlatımı: Senkron modun hız ayarı.", &window);
    adv_body.append(&adv_grid);
    let lut_row = GtkBox::new(Orientation::Horizontal, 8);
    let lut_lbl = Label::new(Some("LUT JSON dosyası"));
    lut_lbl.add_css_class("field-label");
    lut_row.append(&lut_lbl);
    let lut_path = gtk4::Entry::builder().placeholder_text("/path/to/lookup.json").hexpand(true).build();
    lut_row.append(&lut_path);
    let btn_lut_load = ui_button("LUT Yükle");
    let btn_lut_export = ui_button("LUT Dışa Aktar");
    lut_row.append(&btn_lut_load);
    lut_row.append(&btn_lut_export);
    adv_body.append(&lut_row);
    left.append(&adv_box);

    // Y axis
    let (y_box, y_body) = make_card("Y Ekseni Ayarları (X ile aynı kapalıyken)");
    let y_grid = Grid::builder().row_spacing(9).column_spacing(12).build();
    y_grid.set_hexpand(true);
    let y_accel = add_spin(&y_grid, 0, "Y Accel (classic)", 0.0, 20.0, 0.001, 0.005, 4,
        "Y ekseni için classic ivme değeri (X ile aynı kapalıyken kullanılır).", &window);
    let y_exponent = add_spin(&y_grid, 1, "Y Exponent (classic)", 0.01, 10.0, 0.01, 2.0, 3,
        "Y ekseni classic exponent.", &window);
    let y_scale = add_spin(&y_grid, 2, "Y Scale (power)", 0.01, 100.0, 0.01, 1.0, 3,
        "Y ekseni power scale.", &window);
    let y_power_exp = add_spin(&y_grid, 3, "Y Exponent (power)", 0.0001, 5.0, 0.001, 0.05, 4,
        "Y ekseni power exponent.", &window);
    let y_limit = add_spin(&y_grid, 4, "Y Limit", 0.0, 100.0, 0.05, 1.5, 3,
        "Y ekseni limit/tavan.", &window);
    let y_offset = add_spin(&y_grid, 5, "Y Input Offset", 0.0, 500.0, 0.1, 0.0, 2,
        "Y ekseni input offset.", &window);
    let y_output_offset = add_spin(&y_grid, 6, "Y Output Offset", 0.0, 100.0, 0.1, 0.0, 2,
        "Y ekseni output offset.", &window);
    y_body.append(&y_grid);
    left.append(&y_box);

    // Curve preview card
    let (preview_card, preview_body) = make_card("Eğri Önizleme");
    let preview_hint = Label::new(Some("Hız arttıkça kazancın değişimi — ayarlarla anında güncellenir"));
    preview_hint.set_xalign(0.0);
    preview_hint.set_wrap(true);
    preview_hint.add_css_class("hint");
    preview_body.append(&preview_hint);
    let drawing = DrawingArea::new();
    drawing.set_content_width(440);
    drawing.set_content_height(300);
    drawing.set_hexpand(true);
    drawing.set_vexpand(true);
    preview_body.append(&drawing);
    right.append(&preview_card);

    // Status card
    let (status_frame, status_box) = make_card("Durum");
    let status_daemon = Label::new(Some("Daemon: bilinmiyor"));
    status_daemon.set_xalign(0.0);
    status_daemon.set_wrap(true);
    status_daemon.set_max_width_chars(52);
    status_daemon.add_css_class("status-line");
    status_box.append(&status_daemon);

    let status_service = Label::new(Some("Servis: bilinmiyor"));
    status_service.set_xalign(0.0);
    status_service.set_wrap(true);
    status_service.set_max_width_chars(52);
    status_service.add_css_class("status-line");
    status_box.append(&status_service);

    let status_config = Label::new(Some("Config: bilinmiyor"));
    status_config.set_xalign(0.0);
    status_config.set_wrap(true);
    status_config.set_max_width_chars(52);
    status_config.add_css_class("status-line");
    status_box.append(&status_config);

    let status_devices = Label::new(Some("Cihazlar: bilinmiyor"));
    status_devices.set_xalign(0.0);
    status_devices.set_wrap(true);
    status_devices.set_max_width_chars(52);
    status_devices.set_selectable(true);
    status_devices.add_css_class("status-line");
    status_box.append(&status_devices);

    let btn_refresh_status = ui_button("Durum Yenile");
    let btn_install_service = ui_button("Servisi Kur/Etkinleştir (pkexec)");
    let row_status = GtkBox::new(Orientation::Horizontal, 8);
    row_status.append(&btn_refresh_status);
    row_status.append(&btn_install_service);
    status_box.append(&row_status);
    left.append(&status_frame);

    // HID++ card
    let (hidpp_card, hidpp_box) = make_card("HID++ / Cihaz Araçları");
    let btn_hidpp = ui_button("HID++ Durumunu Getir");
    let btn_daemon_ping = ui_button("Daemon Ping");
    let hidpp_row = GtkBox::new(Orientation::Horizontal, 8);
    hidpp_row.append(&btn_daemon_ping);
    hidpp_row.append(&btn_hidpp);
    hidpp_box.append(&hidpp_row);

    let hidraw_lbl = Label::new(Some("HIDRAW"));
    hidraw_lbl.add_css_class("field-label");
    let hidraw_combo = ComboBoxText::new();
    hidraw_combo.append(Some("/dev/hidraw0"), "/dev/hidraw0");
    hidraw_combo.set_active_id(Some("/dev/hidraw0"));
    hidraw_combo.set_hexpand(true);
    let btn_scan = ui_button("Cihazları Tara");
    let hidraw_row = GtkBox::new(Orientation::Horizontal, 8);
    hidraw_row.append(&hidraw_lbl);
    hidraw_row.append(&hidraw_combo);
    hidraw_row.append(&btn_scan);
    hidpp_box.append(&hidraw_row);

    let dpi_lbl = Label::new(Some("DPI"));
    dpi_lbl.add_css_class("field-label");
    let dpi_spin = SpinButton::with_range(100.0, 32000.0, 50.0);
    dpi_spin.set_value(800.0);
    dpi_spin.set_hexpand(true);
    disable_scroll_spin(&dpi_spin);
    let btn_set_dpi = ui_button("DPI Uygula");
    let btn_battery = ui_button("Battery Oku");
    let hidpp_dpi_row = GtkBox::new(Orientation::Horizontal, 8);
    hidpp_dpi_row.append(&dpi_lbl);
    hidpp_dpi_row.append(&dpi_spin);
    hidpp_dpi_row.append(&btn_set_dpi);
    hidpp_dpi_row.append(&btn_battery);
    hidpp_box.append(&hidpp_dpi_row);

    let rate_lbl = Label::new(Some("Rate"));
    rate_lbl.add_css_class("field-label");
    let rate_combo = ComboBoxText::new();
    populate_rate_combo(&rate_combo, &ALL_REPORT_RATES_HZ, Some(1000));
    rate_combo.set_hexpand(true);
    let btn_set_rate = ui_button("Rate Uygula");
    let hidpp_rate_row = GtkBox::new(Orientation::Horizontal, 8);
    hidpp_rate_row.append(&rate_lbl);
    hidpp_rate_row.append(&rate_combo);
    hidpp_rate_row.append(&btn_set_rate);
    hidpp_box.append(&hidpp_rate_row);

    let hidpp_out_title = Label::new(Some("Çıktı"));
    hidpp_out_title.set_xalign(0.0);
    hidpp_out_title.add_css_class("section-title");
    hidpp_box.append(&hidpp_out_title);
    let output_panel = GtkBox::new(Orientation::Vertical, 4);
    output_panel.add_css_class("output-panel");
    let hidpp_out = Label::new(Some("HID++ durumunu görmek için \"HID++ Durumunu Getir\" düğmesine bas."));
    hidpp_out.set_xalign(0.0);
    hidpp_out.set_hexpand(true);
    hidpp_out.set_selectable(true);
    hidpp_out.set_wrap(true);
    hidpp_out.set_wrap_mode(gtk4::pango::WrapMode::WordChar);
    hidpp_out.set_max_width_chars(52);
    hidpp_out.add_css_class("output-text");
    output_panel.append(&hidpp_out);
    hidpp_box.append(&output_panel);
    right.append(&hidpp_card);

    let scroll = ScrolledWindow::builder().child(&root).vexpand(true).build();
    window.set_child(Some(&scroll));

    // daemon status polling (manual button for simplicity)
    {
        let status_daemon_c = status_daemon.clone();
        let status_service_c = status_service.clone();
        let status_config_c = status_config.clone();
        let status_devices_c = status_devices.clone();
        let btn = btn_refresh_status.clone();
        let btn_install = btn_install_service.clone();

        let refresh_status = std::rc::Rc::new(move || {
            match daemon_cmd("active") {
                Ok(r) => status_daemon_c.set_markup(&format!("<span foreground='#34d399'><b>●</b></span> Daemon: aktif (profil: {})", gtk4::glib::markup_escape_text(&r))),
                Err(e) => status_daemon_c.set_markup(&format!("<span foreground='#f87171'><b>●</b></span> Daemon: kapalı ({})", gtk4::glib::markup_escape_text(&e))),
            }
            let svc = std::process::Command::new("bash").arg("-lc").arg("systemctl is-active rawaccel-rust.service 2>/dev/null || true").output();
            let svc_s = svc.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default();
            if svc_s == "active" {
                status_service_c.set_markup("<span foreground='#34d399'><b>●</b></span> Servis: aktif");
            } else {
                let txt = if svc_s.is_empty() { "bilinmiyor".to_string() } else { svc_s };
                status_service_c.set_markup(&format!("<span foreground='#f87171'><b>●</b></span> Servis: {}", gtk4::glib::markup_escape_text(&txt)));
            }
            let p = find_config_path();
            let exists = p.exists();
            let color = if exists { "#34d399" } else { "#f87171" };
            status_config_c.set_markup(&format!("<span foreground='{}'><b>●</b></span> Config: {}", color, gtk4::glib::markup_escape_text(&p.display().to_string())));

            match daemon_cmd("devices") {
                Ok(r) => {
                    let txt = r.trim();
                    if txt.is_empty() || txt == "none" {
                        status_devices_c.set_markup("<span foreground='#f87171'><b>●</b></span> Yakalanan cihaz: yok");
                    } else {
                        status_devices_c.set_markup(&format!("<span foreground='#34d399'><b>●</b></span> Yakalanan cihazlar: {}", gtk4::glib::markup_escape_text(txt)));
                    }
                }
                Err(e) => {
                    status_devices_c.set_markup(&format!("<span foreground='#f87171'><b>●</b></span> Yakalanan cihazlar: {}", gtk4::glib::markup_escape_text(&e)));
                }
            }
        });
        let rs = refresh_status.clone();
        btn.connect_clicked(move |_| { (rs)(); });
        (*refresh_status)();

        let status_c2 = status.clone();
        btn_install.connect_clicked(move |_| {
            std::thread::spawn(|| {
                let home = std::env::var("HOME").unwrap_or_else(|_| "/home/a".into());
                let daemon_src = if std::path::Path::new("/usr/bin/rawaccel-daemon").exists() { "/usr/bin/rawaccel-daemon".to_string() } else { format!("{home}/.local/bin/rawaccel-daemon") };
                let cli_src = if std::path::Path::new("/usr/bin/rawaccel-cli").exists() { "/usr/bin/rawaccel-cli".to_string() } else { format!("{home}/.local/bin/rawaccel-cli") };
                let cfg_src = if std::path::Path::new("/etc/rawaccel/settings.json").exists() { "/etc/rawaccel/settings.json".to_string() } else { format!("{home}/.config/rawaccel/settings.json") };
                let cmd = format!(
                    "install -Dm755 '{daemon_src}' /usr/bin/rawaccel-daemon && install -Dm755 '{cli_src}' /usr/bin/rawaccel-cli && mkdir -p /etc/rawaccel && [ -f /etc/rawaccel/settings.json ] || install -Dm644 '{cfg_src}' /etc/rawaccel/settings.json && cat > /usr/lib/systemd/system/rawaccel-rust.service <<'UNIT'\n[Unit]\nDescription=RawAccel Rust Mouse Daemon\nAfter=multi-user.target\n\n[Service]\nType=simple\nExecStart=/usr/bin/rawaccel-daemon /etc/rawaccel/settings.json\nRestart=on-failure\nRestartSec=1\n\n[Install]\nWantedBy=multi-user.target\nUNIT\n systemctl daemon-reload && systemctl enable --now rawaccel-rust.service"
                );
                let _ = std::process::Command::new("pkexec").arg("bash").arg("-c").arg(cmd).spawn();
            });
            status_c2.set_text("Servis kurulumu istendi (pkexec). Şifreyi onaylayın, sonra Durum Yenile'ye basın.");
        });
    }

    fn refresh_combo(combo: &ComboBoxText, cfg: &AppConfig) {
        combo.remove_all();
        for p in &cfg.profiles { combo.append_text(&p.name); }
        if let Some((i, _)) = cfg.profiles.iter().enumerate().find(|(_, p)| p.name == cfg.active_profile) {
            combo.set_active(Some(i as u32));
        } else { combo.set_active(Some(0)); }
    }

    fn load_selected_into_ui(cfg: &AppConfig, combo: &ComboBoxText, raw_passthrough: &CheckButton, mode_combo: &ComboBoxText, output_dpi: &SpinButton, rotation: &SpinButton, snap: &SpinButton, accel: &SpinButton, exponent: &SpinButton, scale: &SpinButton, power_exp: &SpinButton, limit: &SpinButton, offset: &SpinButton, output_offset: &SpinButton, gain: &CheckButton, speed_min: &SpinButton, speed_max: &SpinButton, device_match_entry: &gtk4::Entry) {
        let name = combo.active_text().map(|s| s.to_string()).unwrap_or_else(|| cfg.active_profile.clone());
        if let Some(p) = cfg.profiles.iter().find(|p| p.name == name).or_else(|| cfg.active_profile()) {
            raw_passthrough.set_active(p.prof.raw_passthrough);
            let m = mode_to_str(p.prof.accel_x.mode);
            mode_combo.set_active_id(Some(m));
            output_dpi.set_value(p.prof.output_dpi);
            rotation.set_value(p.prof.degrees_rotation);
            snap.set_value(p.prof.degrees_snap);
            accel.set_value(p.prof.accel_x.acceleration);
            exponent.set_value(p.prof.accel_x.exponent_classic);
            scale.set_value(p.prof.accel_x.scale);
            power_exp.set_value(p.prof.accel_x.exponent_power);
            limit.set_value(p.prof.accel_x.cap.y);
            offset.set_value(p.prof.accel_x.input_offset);
            output_offset.set_value(p.prof.accel_x.output_offset);
            gain.set_active(p.prof.accel_x.gain);
            speed_min.set_value(p.prof.speed_min);
            speed_max.set_value(p.prof.speed_max);
            device_match_entry.set_text(&p.device_id);
        }
    }

    let update_mode_visibility = {
        let classic_box = classic_box.clone();
        let power_box = power_box.clone();
        let adv_box = adv_box.clone();
        let mode_combo = mode_combo.clone();
        move || {
            let m = mode_combo.active_id().map(|s| s.to_string()).unwrap_or_else(|| "noaccel".into());
            classic_box.set_visible(m == "classic");
            power_box.set_visible(m == "power");
            adv_box.set_visible(matches!(m.as_str(), "natural" | "jump" | "synchronous"));
        }
    };

    refresh_combo(&profile_combo, &cfg.borrow());
    load_selected_into_ui(&cfg.borrow(), &profile_combo, &raw_passthrough, &mode_combo, &output_dpi, &rotation, &snap, &accel, &exponent, &scale, &power_exp, &limit, &offset, &output_offset, &gain, &speed_min, &speed_max, &device_match_entry);
    {
        let c = cfg.borrow();
        let name = profile_combo.active_text().map(|s| s.to_string()).unwrap_or_else(|| c.active_profile.clone());
        if let Some(p) = c.profiles.iter().find(|p| p.name == name).or_else(|| c.active_profile()) {
            decay_rate.set_value(p.prof.accel_x.decay_rate);
            gamma.set_value(p.prof.accel_x.gamma);
            motivity.set_value(p.prof.accel_x.motivity);
            smooth.set_value(p.prof.accel_x.smooth);
            sync_speed.set_value(p.prof.accel_x.sync_speed);
            y_accel.set_value(p.prof.accel_y.acceleration);
            y_exponent.set_value(p.prof.accel_y.exponent_classic);
            y_scale.set_value(p.prof.accel_y.scale);
            y_power_exp.set_value(p.prof.accel_y.exponent_power);
            y_limit.set_value(p.prof.accel_y.limit.max(p.prof.accel_y.cap.y));
            y_offset.set_value(p.prof.accel_y.input_offset);
            y_output_offset.set_value(p.prof.accel_y.output_offset);
            let same = (p.prof.accel_x.acceleration - p.prof.accel_y.acceleration).abs() < 1e-9
                && (p.prof.accel_x.exponent_classic - p.prof.accel_y.exponent_classic).abs() < 1e-9
                && (p.prof.accel_x.scale - p.prof.accel_y.scale).abs() < 1e-9
                && (p.prof.accel_x.exponent_power - p.prof.accel_y.exponent_power).abs() < 1e-9
                && (p.prof.accel_x.limit - p.prof.accel_y.limit).abs() < 1e-9;
            y_same.set_active(same);
            y_box.set_visible(!same);
        }
    }
    update_mode_visibility();
    {
        let y_box_c = y_box.clone();
        let y_same_c = y_same.clone();
        y_same.connect_toggled(move |c| { y_box_c.set_visible(!c.is_active()); });
        y_box.set_visible(!y_same_c.is_active());
    }

    {
        let cfg_c = cfg.clone();
        let combo = profile_combo.clone();
        let raw_passthrough = raw_passthrough.clone(); let mode_combo = mode_combo.clone(); let output_dpi = output_dpi.clone(); let rotation = rotation.clone(); let snap = snap.clone();
        let accel = accel.clone(); let exponent = exponent.clone(); let scale = scale.clone(); let power_exp = power_exp.clone(); let limit = limit.clone(); let offset = offset.clone(); let output_offset = output_offset.clone(); let gain = gain.clone(); let speed_min = speed_min.clone(); let speed_max = speed_max.clone();
        let decay_rate_c = decay_rate.clone(); let gamma_c = gamma.clone(); let motivity_c = motivity.clone(); let smooth_c = smooth.clone(); let sync_speed_c = sync_speed.clone();
        let y_accel_c = y_accel.clone(); let y_exponent_c = y_exponent.clone(); let y_scale_c = y_scale.clone(); let y_power_exp_c = y_power_exp.clone(); let y_limit_c = y_limit.clone(); let y_offset_c = y_offset.clone(); let y_output_offset_c = y_output_offset.clone(); let y_same_c2 = y_same.clone(); let y_box_c2 = y_box.clone();
        let classic_box2 = classic_box.clone(); let power_box2 = power_box.clone(); let adv_box2 = adv_box.clone(); let mode_combo2 = mode_combo.clone();
        let device_match_entry_combo = device_match_entry.clone();
        profile_combo.connect_changed(move |_| {
            let c = cfg_c.borrow();
            load_selected_into_ui(&c, &combo, &raw_passthrough, &mode_combo, &output_dpi, &rotation, &snap, &accel, &exponent, &scale, &power_exp, &limit, &offset, &output_offset, &gain, &speed_min, &speed_max, &device_match_entry_combo);
            let name = combo.active_text().map(|s| s.to_string()).unwrap_or_else(|| c.active_profile.clone());
            if let Some(p) = c.profiles.iter().find(|p| p.name == name).or_else(|| c.active_profile()) {
                decay_rate_c.set_value(p.prof.accel_x.decay_rate);
                gamma_c.set_value(p.prof.accel_x.gamma);
                motivity_c.set_value(p.prof.accel_x.motivity);
                smooth_c.set_value(p.prof.accel_x.smooth);
                sync_speed_c.set_value(p.prof.accel_x.sync_speed);
                y_accel_c.set_value(p.prof.accel_y.acceleration);
                y_exponent_c.set_value(p.prof.accel_y.exponent_classic);
                y_scale_c.set_value(p.prof.accel_y.scale);
                y_power_exp_c.set_value(p.prof.accel_y.exponent_power);
                y_limit_c.set_value(p.prof.accel_y.limit.max(p.prof.accel_y.cap.y));
                y_offset_c.set_value(p.prof.accel_y.input_offset);
                y_output_offset_c.set_value(p.prof.accel_y.output_offset);
                let same = (p.prof.accel_x.acceleration - p.prof.accel_y.acceleration).abs() < 1e-9
                    && (p.prof.accel_x.exponent_classic - p.prof.accel_y.exponent_classic).abs() < 1e-9
                    && (p.prof.accel_x.scale - p.prof.accel_y.scale).abs() < 1e-9
                    && (p.prof.accel_x.exponent_power - p.prof.accel_y.exponent_power).abs() < 1e-9
                    && (p.prof.accel_x.limit - p.prof.accel_y.limit).abs() < 1e-9;
                y_same_c2.set_active(same);
                y_box_c2.set_visible(!same);
            }
            let m = mode_combo2.active_id().map(|s| s.to_string()).unwrap_or_else(|| "noaccel".into());
            classic_box2.set_visible(m == "classic");
            power_box2.set_visible(m == "power");
            adv_box2.set_visible(matches!(m.as_str(), "natural" | "jump" | "synchronous"));
        });
    }

    {
        let classic_box2 = classic_box.clone(); let power_box2 = power_box.clone(); let adv_box2 = adv_box.clone();
        mode_combo.connect_changed(move |mc| {
            let m = mc.active_id().map(|s| s.to_string()).unwrap_or_else(|| "noaccel".into());
            classic_box2.set_visible(m == "classic");
            power_box2.set_visible(m == "power");
            adv_box2.set_visible(matches!(m.as_str(), "natural" | "jump" | "synchronous"));
        });
    }

    {
        let cfg_c = cfg.clone();
        let combo = profile_combo.clone();
        let status_c = status.clone();
        let path_c = path.clone();
        btn_reload.connect_clicked(move |_| {
            match load_config(&path_c) {
                Ok(newcfg) => {
                    *cfg_c.borrow_mut() = newcfg;
                    let c = cfg_c.borrow();
                    refresh_combo(&combo, &c);
                    drop(c);
                    status_c.set_text("Config yüklendi.");
                }
                Err(e) => status_c.set_text(&format!("Yükleme hatası: {e}")),
            }
        });
    }

    let apply_ui_to_cfg = |c: &mut AppConfig, combo: &ComboBoxText, raw_passthrough: &CheckButton, mode_combo: &ComboBoxText, output_dpi: &SpinButton, rotation: &SpinButton, snap: &SpinButton, accel: &SpinButton, exponent: &SpinButton, scale: &SpinButton, power_exp: &SpinButton, limit: &SpinButton, offset: &SpinButton, output_offset: &SpinButton, gain: &CheckButton, speed_min: &SpinButton, speed_max: &SpinButton, device_match_entry: &gtk4::Entry, decay_rate: &SpinButton, gamma: &SpinButton, motivity: &SpinButton, smooth: &SpinButton, sync_speed: &SpinButton, y_same: &CheckButton, y_accel: &SpinButton, y_exponent: &SpinButton, y_scale: &SpinButton, y_power_exp: &SpinButton, y_limit: &SpinButton, y_offset: &SpinButton, y_output_offset: &SpinButton| {
        let name = combo.active_text().map(|s| s.to_string()).unwrap_or_else(|| c.active_profile.clone());
        c.active_profile = name.clone();
        if let Some(p) = c.profiles.iter_mut().find(|p| p.name == name) {
            p.prof.raw_passthrough = raw_passthrough.is_active();
            let m = mode_combo.active_id().map(|s| s.to_string()).unwrap_or_else(|| "noaccel".into());
            let mode = parse_mode_str(&m).unwrap_or(AccelMode::Noaccel);
            p.prof.accel_x.mode = mode;
            p.prof.output_dpi = output_dpi.value();
            p.prof.degrees_rotation = rotation.value();
            p.prof.degrees_snap = snap.value();
            // Apply X
            {
                let a = &mut p.prof.accel_x;
                a.acceleration = accel.value();
                a.exponent_classic = exponent.value();
                a.scale = scale.value();
                a.exponent_power = power_exp.value();
                a.limit = limit.value();
                a.cap.y = limit.value();
                a.input_offset = offset.value();
                a.output_offset = output_offset.value();
                a.gain = gain.is_active();
                a.decay_rate = decay_rate.value();
                a.gamma = gamma.value();
                a.motivity = motivity.value();
                a.smooth = smooth.value();
                a.sync_speed = sync_speed.value();
                a.mode = mode;
            }
            if y_same.is_active() {
                p.prof.accel_y = p.prof.accel_x.clone();
            } else {
                let a = &mut p.prof.accel_y;
                a.acceleration = y_accel.value();
                a.exponent_classic = y_exponent.value();
                a.scale = y_scale.value();
                a.exponent_power = y_power_exp.value();
                a.limit = y_limit.value();
                a.cap.y = y_limit.value();
                a.input_offset = y_offset.value();
                a.output_offset = y_output_offset.value();
                a.gain = gain.is_active();
                a.decay_rate = decay_rate.value();
                a.gamma = gamma.value();
                a.motivity = motivity.value();
                a.smooth = smooth.value();
                a.sync_speed = sync_speed.value();
                a.mode = mode;
            }
            p.prof.speed_min = speed_min.value();
            p.prof.speed_max = speed_max.value();
            p.device_id = device_match_entry.text().to_string();
            p.sanitize();
        }
    };

    {
        let cfg_c = cfg.clone(); let combo = profile_combo.clone(); let status_c = status.clone(); let path_c = path.clone();
        let raw_passthrough = raw_passthrough.clone(); let mode_combo = mode_combo.clone(); let output_dpi = output_dpi.clone(); let rotation = rotation.clone(); let snap = snap.clone();
        let accel = accel.clone(); let exponent = exponent.clone(); let scale = scale.clone(); let power_exp = power_exp.clone(); let limit = limit.clone(); let offset = offset.clone(); let output_offset = output_offset.clone(); let gain = gain.clone(); let speed_min = speed_min.clone(); let speed_max = speed_max.clone();
        let device_match_entry_save = device_match_entry.clone();
        let decay_rate_s = decay_rate.clone(); let gamma_s = gamma.clone(); let motivity_s = motivity.clone(); let smooth_s = smooth.clone(); let sync_speed_s = sync_speed.clone(); let y_same_s = y_same.clone();
        let y_accel_s = y_accel.clone(); let y_exponent_s = y_exponent.clone(); let y_scale_s = y_scale.clone(); let y_power_exp_s = y_power_exp.clone(); let y_limit_s = y_limit.clone(); let y_offset_s = y_offset.clone(); let y_output_offset_s = y_output_offset.clone();
        btn_save.connect_clicked(move |_| {
            let mut c = cfg_c.borrow_mut();
            apply_ui_to_cfg(&mut c, &combo, &raw_passthrough, &mode_combo, &output_dpi, &rotation, &snap, &accel, &exponent, &scale, &power_exp, &limit, &offset, &output_offset, &gain, &speed_min, &speed_max, &device_match_entry_save, &decay_rate_s, &gamma_s, &motivity_s, &smooth_s, &sync_speed_s, &y_same_s, &y_accel_s, &y_exponent_s, &y_scale_s, &y_power_exp_s, &y_limit_s, &y_offset_s, &y_output_offset_s);
            let save_res = save_config_maybe_pkexec(&c, &path_c);
            drop(c);
            match save_res { Ok(_) => status_c.set_text("✅ Kaydedildi."), Err(e) => status_c.set_text(&format!("❌ Kaydetme hatası: {e}")) }
        });
    }

    {
        let cfg_c = cfg.clone(); let combo = profile_combo.clone(); let status_c = status.clone(); let path_c = path.clone();
        let raw_passthrough = raw_passthrough.clone(); let mode_combo = mode_combo.clone(); let output_dpi = output_dpi.clone(); let rotation = rotation.clone(); let snap = snap.clone();
        let accel = accel.clone(); let exponent = exponent.clone(); let scale = scale.clone(); let power_exp = power_exp.clone(); let limit = limit.clone(); let offset = offset.clone(); let output_offset = output_offset.clone(); let gain = gain.clone(); let speed_min = speed_min.clone(); let speed_max = speed_max.clone();
        let device_match_entry_apply = device_match_entry.clone();
        let decay_rate_a = decay_rate.clone(); let gamma_a = gamma.clone(); let motivity_a = motivity.clone(); let smooth_a = smooth.clone(); let sync_speed_a = sync_speed.clone(); let y_same_a = y_same.clone();
        let y_accel_a = y_accel.clone(); let y_exponent_a = y_exponent.clone(); let y_scale_a = y_scale.clone(); let y_power_exp_a = y_power_exp.clone(); let y_limit_a = y_limit.clone(); let y_offset_a = y_offset.clone(); let y_output_offset_a = y_output_offset.clone();
        btn_apply.connect_clicked(move |_| {
            let mut c = cfg_c.borrow_mut();
            apply_ui_to_cfg(&mut c, &combo, &raw_passthrough, &mode_combo, &output_dpi, &rotation, &snap, &accel, &exponent, &scale, &power_exp, &limit, &offset, &output_offset, &gain, &speed_min, &speed_max, &device_match_entry_apply, &decay_rate_a, &gamma_a, &motivity_a, &smooth_a, &sync_speed_a, &y_same_a, &y_accel_a, &y_exponent_a, &y_scale_a, &y_power_exp_a, &y_limit_a, &y_offset_a, &y_output_offset_a);
            let save_res = save_config_maybe_pkexec(&c, &path_c);
            drop(c);
            match save_res {
                Ok(_) => match daemon_cmd("reload") {
                    Ok(r) => status_c.set_text(&format!("✅ Kaydedildi + daemon: {r}")),
                    Err(e) => status_c.set_text(&format!("⚠️ Kaydedildi, daemon reload hata: {e}")),
                },
                Err(e) => status_c.set_text(&format!("❌ Kaydetme hatası: {e}")),
            }
        });
    }

    {
        let status_c = status.clone(); let path_c = path.clone();
        btn_start_daemon.connect_clicked(move |_| {
            let path = path_c.clone();
            std::thread::spawn(move || {
                let daemon_bin = if std::path::Path::new("/usr/bin/rawaccel-daemon").exists() {
                    "/usr/bin/rawaccel-daemon".to_string()
                } else {
                    std::env::var("HOME").unwrap_or_else(|_| "/home/a".into()) + "/.local/bin/rawaccel-daemon"
                };
                let _ = std::process::Command::new("pkexec")
                    .arg(daemon_bin)
                    .arg(path.to_string_lossy().to_string())
                    .spawn();
            });
            status_c.set_text("Daemon başlatma istendi (pkexec). Şifre penceresi çıkabilir.");
        });
    }

    {
        let cfg_c = cfg.clone(); let combo = profile_combo.clone(); let status_c = status.clone();
        btn_new_preset.connect_clicked(move |_| {
            {
                let mut c = cfg_c.borrow_mut();
                let base = "natural";
                let mut name = base.to_string();
                let mut i = 1;
                while c.profiles.iter().any(|p| p.name == name) { i += 1; name = format!("{base}-{i}"); }
                if let Some(mut dp) = presets::make_preset("natural") {
                    dp.name = name.clone(); dp.prof.name = name.clone(); c.profiles.push(dp); c.active_profile = name;
                }
            }
            let c = cfg_c.borrow(); refresh_combo(&combo, &c); drop(c);
            status_c.set_text("Preset eklendi.");
        });
    }
    {
        let cfg_c = cfg.clone(); let combo = profile_combo.clone(); let status_c = status.clone();
        btn_copy_profile.connect_clicked(move |_| {
            let mut c = cfg_c.borrow_mut();
            let name = combo.active_text().map(|s| s.to_string()).unwrap_or_else(|| c.active_profile.clone());
            if let Some(p) = c.profiles.iter().find(|p| p.name == name).cloned() {
                let mut n = format!("{}-copy", p.name);
                let mut i = 1;
                while c.profiles.iter().any(|x| x.name == n) { i += 1; n = format!("{}-copy{}", p.name, i); }
                let mut np = p;
                np.name = n.clone();
                np.prof.name = n.clone();
                c.profiles.push(np);
                c.active_profile = n;
                refresh_combo(&combo, &c);
                status_c.set_text("Profil kopyalandı.");
            }
        });
    }
    {
        let cfg_c = cfg.clone(); let combo = profile_combo.clone(); let status_c = status.clone();
        btn_delete_profile.connect_clicked(move |_| {
            let mut c = cfg_c.borrow_mut();
            if c.profiles.len() <= 1 { status_c.set_text("❌ Son profil silinemez."); return; }
            let name = combo.active_text().map(|s| s.to_string()).unwrap_or_else(|| c.active_profile.clone());
            if let Some(pos) = c.profiles.iter().position(|p| p.name == name) {
                c.profiles.remove(pos);
                c.active_profile = c.profiles.first().map(|p| p.name.clone()).unwrap_or_else(|| "default".into());
                refresh_combo(&combo, &c);
                status_c.set_text("Profil silindi.");
            }
        });
    }
    {
        let cfg_c = cfg.clone(); let combo = profile_combo.clone(); let status_c = status.clone();
        let name_entry = profile_name_entry.clone();
        btn_rename_profile.connect_clicked(move |_| {
            let new_name = name_entry.text().to_string().trim().to_string();
            if new_name.is_empty() { status_c.set_text("❌ Yeni profil adı boş."); return; }
            let mut c = cfg_c.borrow_mut();
            let old = combo.active_text().map(|s| s.to_string()).unwrap_or_else(|| c.active_profile.clone());
            if c.profiles.iter().any(|p| p.name == new_name && p.name != old) { status_c.set_text("❌ Bu isim zaten var."); return; }
            if let Some(p) = c.profiles.iter_mut().find(|p| p.name == old) {
                p.name = new_name.clone();
                p.prof.name = new_name.clone();
                if c.active_profile == old { c.active_profile = new_name.clone(); }
                refresh_combo(&combo, &c);
                status_c.set_text("Profil adı değiştirildi.");
            }
        });
    }

    {
        let status_c = status.clone();
        btn_daemon_ping.connect_clicked(move |_| {
            match daemon_cmd("ping") { Ok(r) => status_c.set_text(&format!("Daemon: {r}")), Err(e) => status_c.set_text(&format!("Daemon hata: {e}")) }
        });
    }
    {
        let cfg_c = cfg.clone();
        let combo = profile_combo.clone();
        let status_c = status.clone();
        let lut_path_c = lut_path.clone();
        btn_lut_export.connect_clicked(move |_| {
            let path = lut_path_c.text().to_string();
            if path.trim().is_empty() { status_c.set_text("❌ LUT dosya yolu boş."); return; }
            let c = cfg_c.borrow();
            let name = combo.active_text().map(|s| s.to_string()).unwrap_or_else(|| c.active_profile.clone());
            if let Some(p) = c.profiles.iter().find(|p| p.name == name) {
                let len = p.prof.accel_x.length.max(0) as usize;
                let data = &p.prof.accel_x.data[..len.min(p.prof.accel_x.data.len())];
                let obj = serde_json::json!({"length": len.min(rawaccel_core::config::LUT_RAW_DATA_CAPACITY), "data": data});
                match serde_json::to_string_pretty(&obj) {
                    Ok(txt) => match std::fs::write(path.trim(), txt) {
                        Ok(_) => status_c.set_text("✅ LUT dışa aktarıldı."),
                        Err(e) => status_c.set_text(&format!("❌ LUT yazma hatası: {e}")),
                    },
                    Err(e) => status_c.set_text(&format!("❌ LUT JSON hatası: {e}")),
                }
            } else {
                status_c.set_text("❌ Profil bulunamadı.");
            }
        });
    }
    {
        let cfg_c = cfg.clone();
        let combo = profile_combo.clone();
        let status_c = status.clone();
        let lut_path_c = lut_path.clone();
        btn_lut_load.connect_clicked(move |_| {
            let path = lut_path_c.text().to_string();
            if path.trim().is_empty() { status_c.set_text("❌ LUT dosya yolu boş."); return; }
            match std::fs::read_to_string(path.trim()) {
                Ok(txt) => {
                    // Accept either {"data":[...], "length":N} or raw array [x1,y1,...]
                    let parsed: Result<serde_json::Value, _> = serde_json::from_str(&txt);
                    match parsed {
                        Ok(v) => match parse_lut_json(&v) {
                            Ok((data, len)) => {
                                let mut c = cfg_c.borrow_mut();
                                let name = combo.active_text().map(|s| s.to_string()).unwrap_or_else(|| c.active_profile.clone());
                                if let Some(p) = c.profiles.iter_mut().find(|p| p.name == name) {
                                    p.prof.accel_x.data = data.clone();
                                    p.prof.accel_x.length = len;
                                    p.prof.accel_y.data = data;
                                    p.prof.accel_y.length = len;
                                    status_c.set_text("✅ LUT yüklendi (profile kaydetmeyi unutma).");
                                } else {
                                    status_c.set_text("❌ Profil bulunamadı.");
                                }
                            }
                            Err(e) => status_c.set_text(&format!("❌ LUT verisi geçersiz: {e}")),
                        },
                        Err(e) => status_c.set_text(&format!("❌ LUT JSON parse hatası: {e}")),
                    }
                }
                Err(e) => status_c.set_text(&format!("❌ LUT dosyası okunamadı: {e}")),
            }
        });
    }
    {
        let out = hidpp_out.clone();
        let rc = rate_combo.clone();
        let he = hidraw_combo.clone();
        btn_hidpp.connect_clicked(move |_| {
            match daemon_cmd("hidpp-status") {
                Ok(r) => {
                    let path = he.active_id().map(|s| s.to_string()).unwrap_or_default();
                    update_rate_combo_from_status(&rc, &path, &r);
                    out.set_text(&r);
                }
                Err(e) => out.set_text(&format!("Hata: {e}")),
            }
        });
    }
    {
        let status_c = status.clone();
        let he = hidraw_combo.clone();
        let ds = dpi_spin.clone();
        btn_set_dpi.connect_clicked(move |_| {
            let path = he.active_id().map(|s| s.to_string()).unwrap_or_else(|| "/dev/hidraw0".into());
            let dpi = ds.value() as u16;
            match daemon_cmd(&format!("set-dpi {} {}", path, dpi)) {
                Ok(r) => status_c.set_text(&format!("DPI: {r}")),
                Err(e) => status_c.set_text(&format!("DPI hata: {e}")),
            }
        });
    }
    {
        let status_c = status.clone();
        let he = hidraw_combo.clone();
        let rc = rate_combo.clone();
        btn_set_rate.connect_clicked(move |_| {
            let path = he.active_id().map(|s| s.to_string()).unwrap_or_else(|| "/dev/hidraw0".into());
            let hz = rc.active_id().and_then(|s| s.parse::<u32>().ok()).unwrap_or(1000);
            match daemon_cmd(&format!("set-rate-hz {} {}", path, hz)) {
                Ok(r) => status_c.set_text(&format!("Rate {hz} Hz: {r}")),
                Err(e) => status_c.set_text(&format!("Rate hata: {e}")),
            }
        });
    }
    {
        let out = hidpp_out.clone();
        let he = hidraw_combo.clone();
        btn_battery.connect_clicked(move |_| {
            let path = he.active_id().map(|s| s.to_string()).unwrap_or_else(|| "/dev/hidraw0".into());
            match daemon_cmd(&format!("battery {}", path)) {
                Ok(r) => out.set_text(&format!("Battery: {r}")),
                Err(e) => out.set_text(&format!("Battery hata: {e}")),
            }
        });
    }
    {
        let hc = hidraw_combo.clone();
        let status_c = status.clone();
        btn_scan.connect_clicked(move |_| {
            match daemon_cmd("hidraw") {
                Ok(r) => {
                    hc.remove_all();
                    let mut first_id: Option<String> = None;
                    let mut preferred_id: Option<String> = None;
                    for line in r.lines() {
                        let p = line.split_whitespace().next().unwrap_or("").trim();
                        if !p.starts_with("/dev/hidraw") { continue; }
                        let name = line
                            .split_once("name=")
                            .map(|(_, n)| n.trim())
                            .unwrap_or("");
                        let label = if name.is_empty() {
                            p.to_string()
                        } else {
                            format!("{}  —  {}", p, name)
                        };
                        if first_id.is_none() { first_id = Some(p.to_string()); }
                        // Prefer the actual peripheral node ("Logitech PRO X 2")
                        // over the generic receiver shell nodes ("Logitech USB
                        // Receiver"), which reject HID++ writes with EPIPE.
                        if preferred_id.is_none()
                            && !name.is_empty()
                            && !name.to_ascii_lowercase().contains("receiver")
                        {
                            preferred_id = Some(p.to_string());
                        }
                        hc.append(Some(p), &label);
                    }
                    if let Some(id) = preferred_id.or(first_id) {
                        hc.set_active_id(Some(&id));
                    } else {
                        hc.append(Some("/dev/hidraw0"), "/dev/hidraw0");
                        hc.set_active_id(Some("/dev/hidraw0"));
                    }
                    status_c.set_text("HIDRAW cihazları tarandı.");
                }
                Err(e) => status_c.set_text(&format!("Tarama hata: {e}")),
            }
        });
    }

    {
        let raw_passthrough_c = raw_passthrough.clone();
        let mode_combo_c = mode_combo.clone();
        let output_dpi_c = output_dpi.clone();
        let accel_c = accel.clone();
        let exponent_c = exponent.clone();
        let scale_c = scale.clone();
        let power_exp_c = power_exp.clone();
        let limit_c = limit.clone();
        let offset_c = offset.clone();
        let output_offset_c = output_offset.clone();
        let gain_c = gain.clone();
        drawing.set_draw_func(move |area, cr, _w, _h| {
            let width = area.content_width() as f64;
            let height = area.content_height() as f64;
            if width < 80.0 || height < 80.0 { return; }

            // Surface matching the card, then a rounded dark chart panel.
            let _ = cr.set_source_rgb(0.102, 0.118, 0.153);
            let _ = cr.paint();
            let radius = 10.0_f64;
            let (w, h) = (width, height);
            cr.new_sub_path();
            cr.arc(w - radius, radius, radius, -std::f64::consts::FRAC_PI_2, 0.0);
            cr.arc(w - radius, h - radius, radius, 0.0, std::f64::consts::FRAC_PI_2);
            cr.arc(radius, h - radius, radius, std::f64::consts::FRAC_PI_2, std::f64::consts::PI);
            cr.arc(radius, radius, radius, std::f64::consts::PI, 1.5 * std::f64::consts::PI);
            cr.close_path();
            let _ = cr.set_source_rgb(0.055, 0.067, 0.086);
            let _ = cr.fill_preserve();
            let _ = cr.set_source_rgba(1.0, 1.0, 1.0, 0.08);
            cr.set_line_width(1.0);
            let _ = cr.stroke();

            let mut prof = rawaccel_core::config::Profile::default();
            prof.raw_passthrough = raw_passthrough_c.is_active();
            let m = mode_combo_c.active_id().map(|s| s.to_string()).unwrap_or_else(|| "noaccel".into());
            let mode = parse_mode_str(&m).unwrap_or(rawaccel_core::config::AccelMode::Noaccel);
            prof.accel_x.mode = mode; prof.accel_y.mode = mode;
            prof.output_dpi = output_dpi_c.value();
            for a in [&mut prof.accel_x, &mut prof.accel_y] {
                a.mode = mode;
                a.acceleration = accel_c.value();
                a.exponent_classic = exponent_c.value();
                a.scale = scale_c.value();
                a.exponent_power = power_exp_c.value();
                a.limit = limit_c.value();
                a.cap.y = limit_c.value();
                a.input_offset = offset_c.value();
                a.output_offset = output_offset_c.value();
                a.gain = gain_c.is_active();
            }
            prof.sanitize();
            let mut modif = rawaccel_core::accel::Modifier::new(&prof);

            let max_in = 100.0_f64;
            let mut max_gain = 1.0_f64;
            let mut pts: Vec<(f64, f64)> = Vec::new();
            for i in 1..=200 {
                let x = (i as f64) * max_in / 200.0;
                let o = if prof.raw_passthrough {
                    rawaccel_core::math::Vec2d::new(x, 0.0)
                } else {
                    modif.modify(rawaccel_core::math::Vec2d::new(x, 0.0), 8.0)
                };
                let gainv = if x.abs() > 0.0001 { (o.x / x).abs() } else { 1.0 };
                if gainv.is_finite() && gainv > max_gain { max_gain = gainv; }
                pts.push((x, if gainv.is_finite() { gainv } else { 1.0 }));
            }
            let mut data_max_gain = max_gain;
            if data_max_gain < 1.0 { data_max_gain = 1.0; }
            let y_max = ((data_max_gain * 1.15 * 2.0).ceil() / 2.0).max(1.5);

            let left = 54.0_f64;
            let right = (w - 16.0).max(left + 10.0);
            let top = 38.0_f64;
            let bottom = (h - 38.0).max(top + 10.0);
            let plot_w = right - left;
            let plot_h = bottom - top;
            let gain_to_y = |g: f64| bottom - (g / y_max).clamp(0.0, 1.0) * plot_h;

            cr.select_font_face("Sans", gtk4::cairo::FontSlant::Normal, gtk4::cairo::FontWeight::Normal);
            cr.set_font_size(10.5);

            // Horizontal grid + gain labels
            let y_steps = 4;
            for k in 0..=y_steps {
                let frac = k as f64 / y_steps as f64;
                let gy = bottom - frac * plot_h;
                let _ = cr.set_source_rgba(1.0, 1.0, 1.0, if k == 0 { 0.18 } else { 0.065 });
                cr.set_line_width(1.0);
                cr.move_to(left, gy);
                cr.line_to(right, gy);
                let _ = cr.stroke();
                let label = format!("{:.1}x", frac * y_max);
                if let Ok(ext) = cr.text_extents(&label) {
                    let _ = cr.set_source_rgba(0.58, 0.64, 0.73, 0.9);
                    cr.move_to(left - 8.0 - ext.width(), gy + ext.height() / 2.0);
                    let _ = cr.show_text(&label);
                }
            }

            // Vertical grid + speed labels
            for k in 0..=4 {
                let frac = k as f64 / 4.0;
                let gx = left + frac * plot_w;
                let _ = cr.set_source_rgba(1.0, 1.0, 1.0, 0.045);
                cr.set_line_width(1.0);
                cr.move_to(gx, top);
                cr.line_to(gx, bottom);
                let _ = cr.stroke();
                let label = format!("{:.0}", frac * max_in);
                if let Ok(ext) = cr.text_extents(&label) {
                    let _ = cr.set_source_rgba(0.58, 0.64, 0.73, 0.85);
                    cr.move_to(gx - ext.width() / 2.0, bottom + 18.0);
                    let _ = cr.show_text(&label);
                }
            }

            // 1.0x reference line
            let _ = cr.save();
            let _ = cr.set_dash(&[4.0, 4.0], 0.0);
            let _ = cr.set_source_rgba(0.65, 0.72, 0.85, 0.35);
            cr.set_line_width(1.0);
            cr.move_to(left, gain_to_y(1.0));
            cr.line_to(right, gain_to_y(1.0));
            let _ = cr.stroke();
            let _ = cr.set_dash(&[], 0.0);
            let _ = cr.restore();

            // Soft fill under the curve
            if !pts.is_empty() {
                cr.move_to(left, bottom);
                for (x, g) in &pts {
                    let px = left + (x / max_in) * plot_w;
                    cr.line_to(px, gain_to_y(*g));
                }
                cr.line_to(right, bottom);
                cr.close_path();
                let _ = cr.set_source_rgba(0.30, 0.62, 1.0, 0.13);
                let _ = cr.fill();
            }

            // Curve
            let _ = cr.set_source_rgb(0.36, 0.68, 1.0);
            cr.set_line_width(2.5);
            cr.set_line_join(gtk4::cairo::LineJoin::Round);
            cr.set_line_cap(gtk4::cairo::LineCap::Round);
            for (idx, (x, g)) in pts.iter().enumerate() {
                let px = left + (x / max_in) * plot_w;
                let py = gain_to_y(*g);
                if idx == 0 { cr.move_to(px, py); } else { cr.line_to(px, py); }
            }
            let _ = cr.stroke();

            // Header + axis captions
            cr.select_font_face("Sans", gtk4::cairo::FontSlant::Normal, gtk4::cairo::FontWeight::Bold);
            cr.set_font_size(12.0);
            let _ = cr.set_source_rgba(0.88, 0.92, 0.98, 0.95);
            cr.move_to(left, 23.0);
            let _ = cr.show_text(&format!("Maks. kazanç: {:.2}x  ·  mod: {}", data_max_gain, m));

            cr.select_font_face("Sans", gtk4::cairo::FontSlant::Normal, gtk4::cairo::FontWeight::Normal);
            cr.set_font_size(10.0);
            let _ = cr.set_source_rgba(0.58, 0.64, 0.73, 0.8);
            let xlabel = "Hız (IPS)";
            if let Ok(ext) = cr.text_extents(xlabel) {
                cr.move_to(right - ext.width(), h - 10.0);
                let _ = cr.show_text(xlabel);
            }
        });
    }

    // redraw on changes
    {
        let redraw = {
            let drawing = drawing.clone();
            Rc::new(move || drawing.queue_draw())
        };
        // connect common controls
        for sp in [&output_dpi,&rotation,&snap,&accel,&exponent,&scale,&power_exp,&limit,&offset,&output_offset,&speed_min,&speed_max] {
            let r = redraw.clone();
            sp.connect_value_changed(move |_| (r)());
        }
        let r = redraw.clone(); mode_combo.connect_changed(move |_| (r)());
        let r = redraw.clone(); raw_passthrough.connect_toggled(move |_| (r)());
        let r = redraw.clone(); profile_combo.connect_changed(move |_| (r)());
    }

    window.present();
}
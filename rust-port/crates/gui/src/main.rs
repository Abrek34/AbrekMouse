use gtk4::prelude::*;
use gtk4::{
    Application, ApplicationWindow, Box as GtkBox, Button, CheckButton, ComboBoxText, DrawingArea, Grid,
    Label, Orientation, ScrolledWindow, SpinButton, MessageDialog, DialogFlags, MessageType, ButtonsType,
};
use rawaccel_core::config::{find_config_path, load_config, save_config, AppConfig, AccelMode};
use rawaccel_core::presets;
use std::cell::RefCell;
use std::rc::Rc;
use std::io::{BufRead, BufReader, Write};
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
                let mut line = String::new();
                reader.read_line(&mut line).map_err(|e| e.to_string())?;
                return Ok(line.trim_end().to_string());
            }
            Err(e) => last_err = format!("{}: {e}", p.display()),
        }
    }
    Err(format!("socket: {last_err}"))
}

fn show_help(parent: &ApplicationWindow, title: &str, text: &str) {
    let d = MessageDialog::new(Some(parent), DialogFlags::MODAL, MessageType::Info, ButtonsType::Ok, text);
    d.set_title(Some(title));
    d.connect_response(|d, _| d.close());
    d.show();
}

fn help_btn(parent: &ApplicationWindow, title: &str, text: &str) -> Button {
    let b = Button::with_label("?");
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

fn build_ui(app: &Application) {
    let provider = gtk4::CssProvider::new();
    provider.load_from_data(
        ".title { font-size: 20px; font-weight: 700; }         .subtitle { opacity: 0.85; margin-bottom: 4px; }         .section-title { font-weight: 700; margin-top: 8px; margin-bottom: 2px; }         .status { padding: 6px 8px; border-radius: 8px; }",
    );
    if let Some(display) = gtk4::gdk::Display::default() {
        gtk4::style_context_add_provider_for_display(&display, &provider, gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION);
    }

    let window = ApplicationWindow::builder()
        .application(app)
        .title("RawAccel - Rust Mouse")
        .default_width(1120)
        .default_height(820)
        .build();
    let hb = gtk4::HeaderBar::new();
    let hb_title = gtk4::Label::new(Some("RawAccel (Rust)"));
    hb_title.add_css_class("title");
    hb.set_title_widget(Some(&hb_title));
    window.set_titlebar(Some(&hb));

    let root = GtkBox::new(Orientation::Vertical, 10);
    root.set_margin_top(14); root.set_margin_bottom(14); root.set_margin_start(14); root.set_margin_end(14);
    let title = Label::new(Some("RawAccel (Rust Port)"));
    title.set_halign(gtk4::Align::Start);
    title.add_css_class("title");
    root.append(&title);
    let subtitle = Label::new(Some("Hızlı ayar, net durum göstergesi, evdev/uinput tabanlı Linux daemon"));
    subtitle.set_halign(gtk4::Align::Start);
    subtitle.add_css_class("subtitle");
    root.append(&subtitle);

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

    let info = Label::new(Some(&format!("Config: {}", path.display())));
    info.set_xalign(0.0);
    info.add_css_class("hint");
    root.append(&info);

    let profile_row = GtkBox::new(Orientation::Horizontal, 8);
    profile_row.append(&Label::new(Some("Profil:")));
    let profile_combo = ComboBoxText::new();
    profile_row.append(&profile_combo);
    let profile_name_entry = gtk4::Entry::builder().placeholder_text("yeni ad").width_chars(10).build();
    profile_row.append(&profile_name_entry);
    let btn_rename_profile = Button::with_label("Adlandır");
    let btn_reload = Button::with_label("Yükle");
    let btn_save = Button::with_label("Kaydet");
    let btn_apply = Button::with_label("Ayarları Uygula");
    btn_apply.add_css_class("suggested-action");
    let btn_start_daemon = Button::with_label("Daemon Başlat (pkexec)");
    let btn_new_preset = Button::with_label("Preset Ekle (natural)");
    let btn_copy_profile = Button::with_label("Kopyala");
    let btn_delete_profile = Button::with_label("Sil");
    profile_row.append(&btn_apply); profile_row.append(&btn_save); profile_row.append(&btn_reload); profile_row.append(&btn_new_preset); profile_row.append(&btn_copy_profile); profile_row.append(&btn_rename_profile); profile_row.append(&btn_delete_profile); profile_row.append(&btn_start_daemon);
    root.append(&profile_row);

    let status = Label::new(Some("Hazır"));
    status.set_xalign(0.0);
    status.add_css_class("status");
    root.append(&status);

    let btn_refresh_status = Button::with_label("Durum Yenile");
    let btn_install_service = Button::with_label("Servisi Kur/Etkinleştir (pkexec)");



    let grid = Grid::builder().row_spacing(6).column_spacing(8).build();
    let mut row = 0i32;

    fn add_row<W: IsA<gtk4::Widget>>(grid: &Grid, row: i32, label: &str, widget: &W, help: &str, win: &ApplicationWindow) {
        let l = Label::new(Some(label)); l.set_xalign(0.0);
        grid.attach(&l, 0, row, 1, 1);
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
    let snap = add_spin(&grid, row, "Snap (derece)", 0.0, 90.0, 1.0, 0.0, 2,
        "Çok küçük açılı hareketleri yatay/dikey yöne yapıştırır.\nÇocuk anlatımı: Çizgiyi düz tutmaya yardım eder.", &window); row+=1;

    let limit = add_spin(&grid, row, "Limit", 0.0, 100.0, 0.05, 1.5, 3,
        "İvmenin ulaşabileceği üst sınır (kazanç limiti). Mouse çok hızlı olsa bile bunun üstüne çıkmaz.\nÇocuk anlatımı: Hızlanmanın tavanı.", &window); row+=1;
    let offset = add_spin(&grid, row, "Input Offset", 0.0, 500.0, 0.1, 0.0, 2,
        "Bu hızdan önce ivme başlamaz. Küçük/yavaş hareketlerde ivme yok gibi davranır.\nÇocuk anlatımı: Şu kadar hızlı hareket edene kadar ivme uyusun.", &window); row+=1;
    let output_offset = add_spin(&grid, row, "Output Offset", 0.0, 100.0, 0.1, 0.0, 2,
        "İvme başladıktan sonra çıkışa eklenen temel değer.\nÇocuk anlatımı: İvme başlayınca ek başlangıç itişi.", &window); row+=1;

    // Mode-specific settings
    let classic_box = GtkBox::new(Orientation::Vertical, 6);
    let classic_grid = Grid::builder().row_spacing(6).column_spacing(8).build();
    let accel = add_spin(&classic_grid, 0, "Acceleration (classic)", 0.0, 20.0, 0.001, 0.005, 4,
        "Classic modda ivmenin ne kadar güçlü olduğunu belirler. Değer büyüdükçe hızlı hareketlerde daha çok hız artar.\nÇocuk anlatımı: Mouse'u hızlı çekince ne kadar ekstra hızlanacağı (sadece Classic).", &window);
    let exponent = add_spin(&classic_grid, 1, "Exponent (classic)", 0.01, 10.0, 0.01, 2.0, 3,
        "Classic modda eğrinin şeklini değiştirir. 2 yaygın değerdir. Büyük değer hızlı hareketleri daha çok etkiler.\nÇocuk anlatımı: Hızlanmanın şekli (sadece Classic).", &window);
    classic_box.append(&Label::new(Some("Classic ayarları")));
    classic_box.append(&classic_grid);
    root.append(&classic_box);

    let power_box = GtkBox::new(Orientation::Vertical, 6);
    let power_grid = Grid::builder().row_spacing(6).column_spacing(8).build();
    let scale = add_spin(&power_grid, 0, "Scale (power)", 0.01, 100.0, 0.01, 1.0, 3,
        "Power modunda eğrinin ölçeğini ayarlar.\nÇocuk anlatımı: Power modunun güç düğmesi.", &window);
    let power_exp = add_spin(&power_grid, 1, "Exponent (power)", 0.0001, 5.0, 0.001, 0.05, 4,
        "Power modunda eğrinin ne kadar sert büyüdüğünü ayarlar.\nÇocuk anlatımı: Power modunda hızlanma ne kadar keskin olsun.", &window);
    power_box.append(&Label::new(Some("Power ayarları")));
    power_box.append(&power_grid);
    root.append(&power_box);

    let adv_box = GtkBox::new(Orientation::Vertical, 6);
    let adv_grid = Grid::builder().row_spacing(6).column_spacing(8).build();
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
    adv_box.append(&Label::new(Some("Gelişmiş mod ayarları (natural/jump/synchronous)")));
    adv_box.append(&adv_grid);
    let lut_row = GtkBox::new(Orientation::Horizontal, 8);
    lut_row.append(&Label::new(Some("LUT JSON dosyası:")));
    let lut_path = gtk4::Entry::builder().placeholder_text("/path/to/lookup.json").hexpand(true).build();
    lut_row.append(&lut_path);
    let btn_lut_load = Button::with_label("LUT Yükle");
    let btn_lut_export = Button::with_label("LUT Dışa Aktar");
    lut_row.append(&btn_lut_load);
    lut_row.append(&btn_lut_export);
    adv_box.append(&lut_row);
    root.append(&adv_box);

    let y_box = GtkBox::new(Orientation::Vertical, 6);
    let y_grid = Grid::builder().row_spacing(6).column_spacing(8).build();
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
    y_box.append(&Label::new(Some("Y ekseni ayarları (X ile aynı kapalıyken)")));
    y_box.append(&y_grid);
    root.append(&y_box);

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
        "Çıkış hızı bunun üstüne çıkarsa kısılır. 0 = kapalı.\nÇocuk anlatımı: Çok uçmasın.", &window); row+=1;

    let main_row = GtkBox::new(Orientation::Horizontal, 16);
    let left = GtkBox::new(Orientation::Vertical, 8);
    let right = GtkBox::new(Orientation::Vertical, 8);
    left.append(&grid);
    main_row.append(&left);
    main_row.append(&right);
    let main_frame = gtk4::Frame::new(Some("Ayarlar ve Grafik"));
    let main_frame_box = GtkBox::new(Orientation::Vertical, 8);
    main_frame_box.set_margin_top(8); main_frame_box.set_margin_bottom(8); main_frame_box.set_margin_start(8); main_frame_box.set_margin_end(8);
    main_frame_box.append(&main_row);
    main_frame.set_child(Some(&main_frame_box));
    root.append(&main_frame);

    let status_frame = gtk4::Frame::new(Some("Durum"));
    let status_box = GtkBox::new(Orientation::Vertical, 6);
    status_box.set_margin_top(8); status_box.set_margin_bottom(8); status_box.set_margin_start(8); status_box.set_margin_end(8);

    let status_daemon = Label::new(Some("Daemon: bilinmiyor"));
    status_daemon.set_xalign(0.0);
    status_box.append(&status_daemon);

    let status_service = Label::new(Some("Servis: bilinmiyor"));
    status_service.set_xalign(0.0);
    status_box.append(&status_service);

    let status_config = Label::new(Some("Config: bilinmiyor"));
    status_config.set_xalign(0.0);
    status_config.set_wrap(true);
    status_box.append(&status_config);

    let status_devices = Label::new(Some("Cihazlar: bilinmiyor"));
    status_devices.set_xalign(0.0);
    status_devices.set_wrap(true);
    status_devices.set_selectable(true);
    status_box.append(&status_devices);

    let row_status = GtkBox::new(Orientation::Horizontal, 8);
    row_status.append(&btn_refresh_status);
    row_status.append(&btn_install_service);
    status_box.append(&row_status);
    status_frame.set_child(Some(&status_box));
    right.append(&status_frame);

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
                Ok(r) => status_daemon_c.set_markup(&format!("<span foreground='green'><b>●</b></span> Daemon: aktif (profil: {})", gtk4::glib::markup_escape_text(&r))),
                Err(e) => status_daemon_c.set_markup(&format!("<span foreground='red'><b>●</b></span> Daemon: kapalı ({})", gtk4::glib::markup_escape_text(&e))),
            }
            let svc = std::process::Command::new("bash").arg("-lc").arg("systemctl is-active rawaccel-rust.service 2>/dev/null || true").output();
            let svc_s = svc.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default();
            if svc_s == "active" {
                status_service_c.set_markup("<span foreground='green'><b>●</b></span> Servis: aktif");
            } else {
                let txt = if svc_s.is_empty() { "bilinmiyor".to_string() } else { svc_s };
                status_service_c.set_markup(&format!("<span foreground='red'><b>●</b></span> Servis: {}", gtk4::glib::markup_escape_text(&txt)));
            }
            let p = find_config_path();
            let exists = p.exists();
            let color = if exists { "green" } else { "red" };
            status_config_c.set_markup(&format!("<span foreground='{}'><b>●</b></span> Config: {}", color, gtk4::glib::markup_escape_text(&p.display().to_string())));

            match daemon_cmd("devices") {
                Ok(r) => {
                    let txt = r.trim();
                    if txt.is_empty() || txt == "none" {
                        status_devices_c.set_markup("<span foreground='red'><b>●</b></span> Yakalanan cihaz: yok");
                    } else {
                        status_devices_c.set_markup(&format!("<span foreground='green'><b>●</b></span> Yakalanan cihazlar: {}", gtk4::glib::markup_escape_text(txt)));
                    }
                }
                Err(e) => {
                    status_devices_c.set_markup(&format!("<span foreground='red'><b>●</b></span> Yakalanan cihazlar: {}", gtk4::glib::markup_escape_text(&e)));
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



    let dev_row = GtkBox::new(Orientation::Horizontal, 8);
    dev_row.append(&Label::new(Some("Cihaz eşleşme (ad/id):")));
    let device_match_entry = gtk4::Entry::builder().placeholder_text("örn. Logitech").build();
    dev_row.append(&device_match_entry);
    dev_row.append(&help_btn(&window, "Cihaz eşleşme", "Bu profilin hangi mouse için kullanılacağını belirler. Mouse adı/id içinde bu yazı geçerse bu profil seçilir. Boş bırakırsan aktif profil kullanılır.\nÇocuk anlatımı: Bu ayar hangi mouse'a ait?"));
    root.append(&dev_row);

    let hidpp_frame = gtk4::Frame::new(Some("HID++ / Cihaz Araçları (Gelişmiş)"));
    let hidpp_box = GtkBox::new(Orientation::Vertical, 8);
    hidpp_box.set_margin_top(8); hidpp_box.set_margin_bottom(8); hidpp_box.set_margin_start(8); hidpp_box.set_margin_end(8);

    let hidpp_row = GtkBox::new(Orientation::Horizontal, 8);
    let btn_hidpp = Button::with_label("HID++ Durumunu Getir");
    let btn_daemon_ping = Button::with_label("Daemon Ping");
    hidpp_row.append(&btn_daemon_ping); hidpp_row.append(&btn_hidpp);
    hidpp_box.append(&hidpp_row);

    let hidpp_set_row = GtkBox::new(Orientation::Horizontal, 8);
    hidpp_set_row.append(&Label::new(Some("HIDRAW:")));
    let hidraw_combo = ComboBoxText::new();
    hidraw_combo.append_text("/dev/hidraw0");
    hidraw_combo.set_active(Some(0));
    hidpp_set_row.append(&hidraw_combo);
    let btn_scan = Button::with_label("Cihazları Tara");
    hidpp_set_row.append(&btn_scan);
    hidpp_set_row.append(&Label::new(Some("DPI:")));
    let dpi_spin = SpinButton::with_range(100.0, 32000.0, 50.0);
    dpi_spin.set_value(800.0);
    disable_scroll_spin(&dpi_spin);
    hidpp_set_row.append(&dpi_spin);
    let btn_set_dpi = Button::with_label("DPI Uygula");
    hidpp_set_row.append(&btn_set_dpi);
    hidpp_set_row.append(&Label::new(Some("Rate ms:")));
    let rate_spin = SpinButton::with_range(1.0, 8.0, 1.0);
    rate_spin.set_value(1.0);
    disable_scroll_spin(&rate_spin);
    hidpp_set_row.append(&rate_spin);
    let btn_set_rate = Button::with_label("Rate Uygula");
    hidpp_set_row.append(&btn_set_rate);
    let btn_battery = Button::with_label("Battery Oku");
    hidpp_set_row.append(&btn_battery);
    hidpp_box.append(&hidpp_set_row);

    let hidpp_out_title = Label::new(Some("Çıktı:"));
    hidpp_out_title.set_xalign(0.0);
    hidpp_out_title.add_css_class("section-title");
    hidpp_box.append(&hidpp_out_title);
    let hidpp_out = Label::new(Some("")); hidpp_out.set_xalign(0.0); hidpp_out.set_selectable(true); hidpp_out.set_wrap(true);
    hidpp_box.append(&hidpp_out);
    hidpp_frame.set_child(Some(&hidpp_box));
    root.append(&hidpp_frame);

    // Curve preview (right side)
    let curve_title = Label::new(Some("Eğri önizleme (hız -> kazanç)"));
    curve_title.set_xalign(0.0);
    right.append(&curve_title);
    let drawing = DrawingArea::new();
    drawing.set_content_width(520);
    drawing.set_content_height(320);
    drawing.set_hexpand(true);
    drawing.set_vexpand(true);
    right.append(&drawing);


    let scroll = ScrolledWindow::builder().child(&root).vexpand(true).build();
    window.set_child(Some(&scroll));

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
                let obj = serde_json::json!({"length": p.prof.accel_x.length, "data": p.prof.accel_x.data});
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
                        Ok(v) => {
                            let (data, len) = if let Some(arr) = v.get("data").and_then(|d| d.as_array()) {
                                let data: Vec<f32> = arr.iter().filter_map(|n| n.as_f64().map(|x| x as f32)).collect();
                                let len = v.get("length").and_then(|n| n.as_i64()).unwrap_or(data.len() as i64) as i32;
                                (data, len)
                            } else if let Some(arr) = v.as_array() {
                                let data: Vec<f32> = arr.iter().filter_map(|n| n.as_f64().map(|x| x as f32)).collect();
                                let len = data.len() as i32;
                                (data, len)
                            } else { (Vec::<f32>::new(), 0) };
                            if data.len() < 4 || len < 4 {
                                status_c.set_text("❌ LUT verisi geçersiz (en az 2 nokta gerekir).");
                                return;
                            }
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
                        Err(e) => status_c.set_text(&format!("❌ LUT JSON parse hatası: {e}")),
                    }
                }
                Err(e) => status_c.set_text(&format!("❌ LUT dosyası okunamadı: {e}")),
            }
        });
    }
    {
        let out = hidpp_out.clone();
        btn_hidpp.connect_clicked(move |_| {
            match daemon_cmd("hidpp-status") { Ok(r) => out.set_text(&r), Err(e) => out.set_text(&format!("Hata: {e}")) }
        });
    }
    {
        let status_c = status.clone();
        let he = hidraw_combo.clone();
        let ds = dpi_spin.clone();
        btn_set_dpi.connect_clicked(move |_| {
            let path = he.active_text().map(|s| s.to_string()).unwrap_or_else(|| "/dev/hidraw0".into());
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
        let rs = rate_spin.clone();
        btn_set_rate.connect_clicked(move |_| {
            let path = he.active_text().map(|s| s.to_string()).unwrap_or_else(|| "/dev/hidraw0".into());
            let ms = rs.value() as u8;
            match daemon_cmd(&format!("set-rate {} {}", path, ms)) {
                Ok(r) => status_c.set_text(&format!("Rate: {r}")),
                Err(e) => status_c.set_text(&format!("Rate hata: {e}")),
            }
        });
    }
    {
        let out = hidpp_out.clone();
        let he = hidraw_combo.clone();
        btn_battery.connect_clicked(move |_| {
            let path = he.active_text().map(|s| s.to_string()).unwrap_or_else(|| "/dev/hidraw0".into());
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
                    let mut any=false;
                    for line in r.lines() {
                        let p = line.split_whitespace().next().unwrap_or("").trim();
                        if p.starts_with("/dev/hidraw") { hc.append_text(p); any=true; }
                    }
                    if !any { hc.append_text("/dev/hidraw0"); }
                    hc.set_active(Some(0));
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
            let _ = cr.set_source_rgb(0.96, 0.96, 0.96);
            let _ = cr.paint();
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
            // axes
            let _ = cr.set_source_rgb(0.7,0.7,0.7);
            cr.set_line_width(1.0);
            cr.move_to(40.0, 10.0); cr.line_to(40.0, height-30.0); cr.line_to(width-10.0, height-30.0); let _ = cr.stroke();
            let max_in = 100.0;
            let mut max_gain = 1.0f64;
            let mut pts: Vec<(f64,f64)> = Vec::new();
            for i in 1..=200 {
                let x = (i as f64) * max_in / 200.0;
                let o = if prof.raw_passthrough { rawaccel_core::math::Vec2d::new(x,0.0) } else { modif.modify(rawaccel_core::math::Vec2d::new(x, 0.0), 8.0) };
                let gainv = if x.abs() > 0.0001 { (o.x / x).abs() } else { 1.0 };
                if gainv.is_finite() && gainv > max_gain { max_gain = gainv; }
                pts.push((x, if gainv.is_finite() { gainv } else { 1.0 }));
            }
            if max_gain < 2.0 { max_gain = 2.0; }
            max_gain *= 1.1;
            let plot_w = (width - 60.0).max(10.0);
            let plot_h = (height - 50.0).max(10.0);
            let _ = cr.set_source_rgb(0.1,0.4,0.8);
            cr.set_line_width(2.0);
            for (idx,(x,g)) in pts.iter().enumerate() {
                let px = 40.0 + (x / max_in) * plot_w;
                let py = (height-30.0) - ((g / max_gain) * plot_h);
                if idx==0 { cr.move_to(px,py);} else { cr.line_to(px,py); }
            }
            let _ = cr.stroke();
            let _ = cr.set_source_rgb(0.2,0.2,0.2);
            cr.select_font_face("Sans", gtk4::cairo::FontSlant::Normal, gtk4::cairo::FontWeight::Normal);
            cr.set_font_size(12.0);
            cr.move_to(10.0, 20.0); let _ = cr.show_text(&format!("max gain ~{:.2}x  mode={}", max_gain/1.1, m));
        });
    }

    // redraw on changes
    {
        let drawing_c = drawing.clone();
        let cfg_c = cfg.clone();
        let combo = profile_combo.clone();
        let raw_passthrough = raw_passthrough.clone(); let mode_combo = mode_combo.clone(); let output_dpi = output_dpi.clone(); let rotation = rotation.clone(); let snap = snap.clone();
        let accel = accel.clone(); let exponent = exponent.clone(); let scale = scale.clone(); let power_exp = power_exp.clone(); let limit = limit.clone(); let offset = offset.clone(); let output_offset = output_offset.clone(); let gain = gain.clone(); let speed_min = speed_min.clone(); let speed_max = speed_max.clone();
        let redraw = Rc::new({
            let drawing_c = drawing_c.clone();
            move || drawing_c.queue_draw()
        });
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
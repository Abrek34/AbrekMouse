use gtk4::prelude::*;
use gtk4::{Application, ApplicationWindow, Box as GtkBox, Button, Label, Orientation, ScrolledWindow, TextView};
use std::process::Command;

fn main() {
    let app = Application::builder().application_id("io.github.rawaccel.rustmouse.installer").build();
    app.connect_activate(build_ui);
    app.run();
}

fn run_cmd(cmd: &str) -> (bool, String) {
    let out = Command::new("bash").arg("-lc").arg(cmd).output();
    match out {
        Ok(o) => {
            let mut s = String::new();
            s.push_str(&String::from_utf8_lossy(&o.stdout));
            s.push_str(&String::from_utf8_lossy(&o.stderr));
            if s.trim().is_empty() { s = format!("(exit {})", o.status); }
            (o.status.success(), s)
        }
        Err(e) => (false, format!("error: {e}")),
    }
}

fn detect_pm() -> &'static str {
    if Command::new("bash").arg("-lc").arg("command -v pacman").output().map(|o| o.status.success()).unwrap_or(false) { "pacman" }
    else if Command::new("bash").arg("-lc").arg("command -v apt").output().map(|o| o.status.success()).unwrap_or(false) { "apt" }
    else if Command::new("bash").arg("-lc").arg("command -v dnf").output().map(|o| o.status.success()).unwrap_or(false) { "dnf" }
    else { "unknown" }
}

fn project_dir() -> String {
    // Prefer current dir if it looks like the project
    if std::path::Path::new("Cargo.toml").exists() && std::path::Path::new("crates/core").exists() {
        return std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from(".")).to_string_lossy().to_string();
    }
    // If launched from inside project target dirs
    if let Ok(exe) = std::env::current_exe() {
        let mut p = exe;
        for _ in 0..6 {
            if p.join("Cargo.toml").exists() && p.join("crates/core").exists() {
                return p.to_string_lossy().to_string();
            }
            if !p.pop() { break; }
        }
    }
    std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from(".")).to_string_lossy().to_string()
}

fn build_ui(app: &Application) {
    let window = ApplicationWindow::builder().application(app).title("RawAccel Rust - Kurulum").default_width(980).default_height(680).build();
    let root = GtkBox::new(Orientation::Vertical, 10);
    root.set_margin_top(12); root.set_margin_bottom(12); root.set_margin_start(12); root.set_margin_end(12);

    root.append(&Label::new(Some("RawAccel (Rust Port) - Kurulum / Güncelleme / Kaldırma")));
    let pm = detect_pm();
    let pd = project_dir();
    let info = Label::new(Some(&format!("Paket yöneticisi: {pm}\nProje klasörü: {pd}\nBu araç başka bir bilgisayarda da kullanılacak şekilde bağımlılıkları kurar, derler ve sistemi kurar.")));
    info.set_xalign(0.0); info.set_wrap(true);
    root.append(&info);

    let row1 = GtkBox::new(Orientation::Horizontal, 8);
    let btn_deps = Button::with_label("1) Bağımlılıkları Kur");
    let btn_build = Button::with_label("2) Derle");
    let btn_install = Button::with_label("3) Sisteme Kur");
    let btn_service = Button::with_label("4) Servisi Etkinleştir");
    let btn_remove = Button::with_label("Kaldır");
    row1.append(&btn_deps); row1.append(&btn_build); row1.append(&btn_install); row1.append(&btn_service); row1.append(&btn_remove);
    root.append(&row1);

    let status = Label::new(Some("Hazır."));
    status.set_xalign(0.0);
    root.append(&status);

    let tv = TextView::new();
    tv.set_editable(false);
    tv.set_monospace(true);
    let buf = tv.buffer();
    let sw = ScrolledWindow::builder().child(&tv).vexpand(true).hexpand(true).build();
    root.append(&sw);

    let log = |buf: gtk4::TextBuffer, msg: String| {
        let mut end = buf.end_iter();
        buf.insert(&mut end, &msg);
        let mut end2 = buf.end_iter();
        buf.insert(&mut end2, "\n");
    };

    {
        let buf = buf.clone(); let status = status.clone();
        btn_deps.connect_clicked(move |_| {
            status.set_text("Bağımlılıklar kuruluyor...");
                        let cmd = match detect_pm() {
                "pacman" => "pkexec bash -lc 'pacman -S --needed --noconfirm base-devel gtk4 pkgconf libevdev; if command -v cargo >/dev/null 2>&1 || [ -x /usr/bin/cargo ] || [ -x /home/a/.cargo/bin/cargo ]; then echo rust-cargo-zaten-var; else pacman -S --needed --noconfirm rust; fi'",
                "apt" => "pkexec bash -lc 'apt update && apt install -y build-essential curl pkg-config libgtk-4-dev libevdev-dev libudev-dev'",
                "dnf" => "pkexec bash -lc 'dnf install -y gcc gcc-c++ make rust cargo gtk4-devel libevdev-devel pkgconf-pkg-config systemd-devel'",
                _ => "echo 'Desteklenmeyen paket yöneticisi. Elle kurun: rust, gtk4, libevdev, pkgconf, base-devel'",
            };
            log(buf.clone(), format!("$ {cmd}"));
            let (ok, out) = run_cmd(cmd);
            log(buf.clone(), out);
            status.set_text(if ok { "Bağımlılıklar tamam." } else { "Bağımlılık kurulumunda hata." });
        });
    }
    {
        let buf = buf.clone(); let status = status.clone();
        btn_build.connect_clicked(move |_| {
            status.set_text("Derleniyor...");
            let pd = project_dir();
            let cmd = format!("cd '{}' && source \"$HOME/.cargo/env\" 2>/dev/null || true && cargo build --release -p rawaccel-cli -p rawaccel-daemon && cargo build --release --manifest-path crates/gui/Cargo.toml", pd);
            log(buf.clone(), format!("$ {cmd}"));
            let (ok, out) = run_cmd(&cmd);
            log(buf.clone(), out);
            status.set_text(if ok { "Derleme tamam." } else { "Derleme hatası." });
        });
    }
    {
        let buf = buf.clone(); let status = status.clone();
        btn_install.connect_clicked(move |_| {
            status.set_text("Kuruluyor...");
            let pd = project_dir();
            let cmd = format!(r#"pkexec bash -lc 'set -e
PD="{pd}"
install -Dm755 "$PD/target/release/rawaccel-daemon" /usr/bin/rawaccel-daemon
install -Dm755 "$PD/target/release/rawaccel-cli" /usr/bin/rawaccel-cli
install -Dm755 "$PD/crates/gui/target/release/rawaccel-gui" /usr/bin/rawaccel-gui
install -Dm755 "$PD/crates/gui/target/release/installer" /usr/bin/rawaccel-installer || true
mkdir -p /etc/rawaccel
[ -f /etc/rawaccel/settings.json ] || install -Dm644 "$PD/config/default.json" /etc/rawaccel/settings.json
install -Dm644 "$PD/scripts/rawaccel-rust.service" /usr/lib/systemd/system/rawaccel-rust.service
install -Dm644 "$PD/scripts/99-rawaccel.rules" /usr/lib/udev/rules.d/99-rawaccel.rules
install -Dm644 "$PD/scripts/rawaccel.desktop" /usr/share/applications/rawaccel-rust.desktop
udevadm control --reload-rules || true
udevadm trigger --subsystem-match=hidraw || true
systemctl daemon-reload || true
systemctl try-restart rawaccel-rust.service || true
echo KURULUM_TAMAM'"#);
            log(buf.clone(), "$ pkexec install ...".to_string());
            let (ok, out) = run_cmd(&cmd);
            log(buf.clone(), out);
            status.set_text(if ok { "Kurulum tamam." } else { "Kurulum hatası." });
        });
    }
    {
        let buf = buf.clone(); let status = status.clone();
        btn_service.connect_clicked(move |_| {
            status.set_text("Servis etkinleştiriliyor...");
            let cmd = "pkexec bash -lc 'systemctl daemon-reload && systemctl enable rawaccel-rust.service && systemctl restart rawaccel-rust.service && systemctl status rawaccel-rust.service --no-pager -l | tail -30'";
            log(buf.clone(), format!("$ {cmd}"));
            let (ok, out) = run_cmd(cmd);
            log(buf.clone(), out);
            status.set_text(if ok { "Servis etkin." } else { "Servis hatası." });
        });
    }
    {
        let buf = buf.clone(); let status = status.clone();
        btn_remove.connect_clicked(move |_| {
            status.set_text("Kaldırılıyor...");
            let cmd = r#"pkexec bash -lc 'systemctl disable --now rawaccel-rust.service || true; rm -f /usr/bin/rawaccel-daemon /usr/bin/rawaccel-cli /usr/bin/rawaccel-gui /usr/bin/rawaccel-installer /usr/lib/systemd/system/rawaccel-rust.service /usr/lib/udev/rules.d/99-rawaccel.rules /usr/share/applications/rawaccel-rust.desktop; systemctl daemon-reload || true; echo KALDIRILDI'"#;
            log(buf.clone(), "$ pkexec remove ...".to_string());
            let (ok, out) = run_cmd(cmd);
            log(buf.clone(), out);
            status.set_text(if ok { "Kaldırma tamam." } else { "Kaldırma hatası." });
        });
    }

    window.set_child(Some(&root));
    window.present();
}

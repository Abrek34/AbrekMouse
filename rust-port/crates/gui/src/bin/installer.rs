use gtk4::prelude::*;
use gtk4::{Application, ApplicationWindow, Box as GtkBox, Button, Label, Orientation, ScrolledWindow, TextView};
use std::cell::Cell;
use std::process::Command;
use std::rc::Rc;
use std::sync::mpsc;
use std::time::Duration;

fn main() {
    let app = Application::builder().application_id("io.github.rawaccel.rustmouse.installer").build();
    app.connect_activate(build_ui);
    app.run();
}

/// Quote a value for safe single-quoted POSIX shell embedding.
fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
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

/// Run a shell command on a worker thread so the GTK main loop stays
/// responsive during long builds and package installation.
fn spawn_cmd_async<F>(cmd: String, on_done: F)
where
    F: FnOnce(bool, String) + 'static,
{
    let (tx, rx) = mpsc::channel::<(bool, String)>();
    std::thread::spawn(move || {
        let _ = tx.send(run_cmd(&cmd));
    });
    let mut on_done = Some(on_done);
    gtk4::glib::timeout_add_local(Duration::from_millis(50), move || {
        match rx.try_recv() {
            Ok((ok, out)) => {
                if let Some(f) = on_done.take() { f(ok, out); }
                gtk4::glib::ControlFlow::Break
            }
            Err(mpsc::TryRecvError::Empty) => gtk4::glib::ControlFlow::Continue,
            Err(mpsc::TryRecvError::Disconnected) => {
                if let Some(f) = on_done.take() {
                    f(false, "İşlem beklenmedik şekilde kesildi.".into());
                }
                gtk4::glib::ControlFlow::Break
            }
        }
    });
}

fn append_log(buf: &gtk4::TextBuffer, msg: &str) {
    let mut end = buf.end_iter();
    buf.insert(&mut end, msg);
    let mut end2 = buf.end_iter();
    buf.insert(&mut end2, "\n");
}

fn detect_pm() -> &'static str {
    if Command::new("bash").arg("-lc").arg("command -v pacman").output().map(|o| o.status.success()).unwrap_or(false) { "pacman" }
    else if Command::new("bash").arg("-lc").arg("command -v apt").output().map(|o| o.status.success()).unwrap_or(false) { "apt" }
    else if Command::new("bash").arg("-lc").arg("command -v dnf").output().map(|o| o.status.success()).unwrap_or(false) { "dnf" }
    else { "unknown" }
}

fn current_user() -> String {
    std::env::var("USER")
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| std::env::var("LOGNAME").ok().filter(|s| !s.is_empty()))
        .or_else(|| {
            Command::new("id")
                .arg("-un")
                .output()
                .ok()
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_default()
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
    let info = Label::new(Some(&format!("Paket yöneticisi: {pm}\nProje klasörü: {pd}\nBu araç bağımlılıkları kurar, derler ve sistemi kurar. Kurulum mevcut /etc/rawaccel/settings.json dosyasını korur.")));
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

    // One long-running operation at a time; buttons stay responsive but
    // ignore extra clicks while an async command is in flight.
    let busy = Rc::new(Cell::new(false));

    {
        let buf = buf.clone(); let status = status.clone(); let busy = busy.clone();
        btn_deps.connect_clicked(move |_| {
            if busy.get() { status.set_text("Başka bir işlem sürüyor…"); return; }
            busy.set(true);
            status.set_text("Bağımlılıklar kuruluyor...");
            let cmd = match detect_pm() {
                "pacman" => "pkexec bash -lc 'pacman -S --needed --noconfirm base-devel gtk4 pkgconf libevdev; if ! command -v cargo >/dev/null 2>&1 && [ ! -x /usr/bin/cargo ]; then pacman -S --needed --noconfirm rust; fi'",
                "apt" => "pkexec bash -lc 'apt update && apt install -y build-essential curl pkg-config cargo rustc libgtk-4-dev libevdev-dev libudev-dev'",
                "dnf" => "pkexec bash -lc 'dnf install -y gcc gcc-c++ make rust cargo gtk4-devel libevdev-devel pkgconf-pkg-config systemd-devel'",
                _ => "echo 'Desteklenmeyen paket yöneticisi. Elle kurun: rust, gtk4, libevdev, pkgconf, base-devel'",
            };
            append_log(&buf, &format!("$ {cmd}"));
            let buf2 = buf.clone(); let status2 = status.clone(); let busy2 = busy.clone();
            spawn_cmd_async(cmd.to_string(), move |ok, out| {
                append_log(&buf2, &out);
                status2.set_text(if ok { "Bağımlılıklar tamam." } else { "Bağımlılık kurulumunda hata." });
                busy2.set(false);
            });
        });
    }
    {
        let buf = buf.clone(); let status = status.clone(); let busy = busy.clone();
        btn_build.connect_clicked(move |_| {
            if busy.get() { status.set_text("Başka bir işlem sürüyor…"); return; }
            busy.set(true);
            status.set_text("Derleniyor...");
            let pdq = sh_quote(&project_dir());
            let cmd = format!("cd {pdq} && source \"$HOME/.cargo/env\" 2>/dev/null || true; cd {pdq} && cargo build --release -p rawaccel-core -p rawaccel-cli -p rawaccel-daemon && cargo build --release --manifest-path crates/gui/Cargo.toml --bins");
            append_log(&buf, &format!("$ {cmd}"));
            let buf2 = buf.clone(); let status2 = status.clone(); let busy2 = busy.clone();
            spawn_cmd_async(cmd, move |ok, out| {
                append_log(&buf2, &out);
                status2.set_text(if ok { "Derleme tamam." } else { "Derleme hatası." });
                busy2.set(false);
            });
        });
    }
    {
        let buf = buf.clone(); let status = status.clone(); let busy = busy.clone();
        btn_install.connect_clicked(move |_| {
            if busy.get() { status.set_text("Başka bir işlem sürüyor…"); return; }
            busy.set(true);
            status.set_text("Kuruluyor...");
            // The project directory and invoking user are passed as positional
            // arguments and never interpolated into the root shell script text.
            let script = r#"set -e
PD="$1"
CALLER="${2:-}"
install -Dm755 "$PD/target/release/rawaccel-daemon" /usr/bin/rawaccel-daemon-rust
install -Dm755 "$PD/target/release/rawaccel-cli" /usr/bin/rawaccel-cli-rust
install -Dm755 "$PD/crates/gui/target/release/rawaccel-gui" /usr/bin/rawaccel-gui-rust
if [ -x "$PD/crates/gui/target/release/installer" ]; then
    install -Dm755 "$PD/crates/gui/target/release/installer" /usr/bin/rawaccel-installer-rust
fi
mkdir -p /etc/rawaccel
if [ ! -f /etc/rawaccel/settings.json ]; then
    install -Dm644 "$PD/config/default.json" /etc/rawaccel/settings.json
fi
chown root:root /etc/rawaccel /etc/rawaccel/settings.json 2>/dev/null || true
chmod 0755 /etc/rawaccel 2>/dev/null || true
chmod 0644 /etc/rawaccel/settings.json 2>/dev/null || true
install -Dm644 "$PD/scripts/rawaccel-rust.service" /usr/lib/systemd/system/rawaccel-rust.service
install -Dm644 "$PD/scripts/99-rawaccel-rust.rules" /usr/lib/udev/rules.d/99-rawaccel-rust.rules
install -Dm644 "$PD/scripts/50-rawaccel-rust.quirks" /usr/share/libinput/50-rawaccel-rust.quirks
install -Dm644 "$PD/scripts/rawaccel-rust.desktop" /usr/share/applications/rawaccel-rust.desktop
mkdir -p /etc/modules-load.d
printf '%s\n' uinput > /etc/modules-load.d/rawaccel-rust.conf
modprobe uinput 2>/dev/null || true
udevadm control --reload-rules || true
udevadm trigger --subsystem-match=input || true
udevadm trigger --subsystem-match=hidraw || true
udevadm trigger --subsystem-match=misc --sysname-match=uinput || true
if [ -z "$CALLER" ] && [ -n "${PKEXEC_UID:-}" ]; then
    CALLER="$(getent passwd "$PKEXEC_UID" | cut -d: -f1)"
fi
if [ -n "$CALLER" ] && [ "$CALLER" != root ] && id "$CALLER" >/dev/null 2>&1; then
    if ! id -nG "$CALLER" | tr ' ' '\n' | grep -qx input; then
        usermod -aG input "$CALLER" >/dev/null 2>&1 || true
        echo "NOTE: '$CALLER' input grubuna eklendi."
    fi
    echo "NOTE: GUI/CLI'nin input grubuyla erişebilmesi için oturumu kapatıp yeniden açın."
fi
systemctl daemon-reload || true
systemctl enable --now rawaccel-rust.service || true
systemctl try-restart rawaccel-rust.service || true
echo KURULUM_TAMAM
"#;
            let cmd = format!(
                "pkexec bash -c {} rawaccel-installer {} {}",
                sh_quote(script),
                sh_quote(&project_dir()),
                sh_quote(&current_user())
            );
            append_log(&buf, "$ pkexec install ...");
            let buf2 = buf.clone(); let status2 = status.clone(); let busy2 = busy.clone();
            spawn_cmd_async(cmd, move |ok, out| {
                append_log(&buf2, &out);
                status2.set_text(if ok { "Kurulum tamam." } else { "Kurulum hatası." });
                busy2.set(false);
            });
        });
    }
    {
        let buf = buf.clone(); let status = status.clone(); let busy = busy.clone();
        btn_service.connect_clicked(move |_| {
            if busy.get() { status.set_text("Başka bir işlem sürüyor…"); return; }
            busy.set(true);
            status.set_text("Servis etkinleştiriliyor...");
            let cmd = "pkexec bash -lc 'systemctl daemon-reload && systemctl enable rawaccel-rust.service && systemctl restart rawaccel-rust.service && systemctl status rawaccel-rust.service --no-pager -l | tail -30'".to_string();
            append_log(&buf, &format!("$ {cmd}"));
            let buf2 = buf.clone(); let status2 = status.clone(); let busy2 = busy.clone();
            spawn_cmd_async(cmd, move |ok, out| {
                append_log(&buf2, &out);
                status2.set_text(if ok { "Servis etkin." } else { "Servis hatası." });
                busy2.set(false);
            });
        });
    }
    {
        let buf = buf.clone(); let status = status.clone(); let busy = busy.clone();
        btn_remove.connect_clicked(move |_| {
            if busy.get() { status.set_text("Başka bir işlem sürüyor…"); return; }
            busy.set(true);
            status.set_text("Kaldırılıyor...");
            // Only the Rust port's "-rust" artifacts are removed; the C++
            // reference port shares /usr/bin/rawaccel-* and must stay intact.
            let cmd = r#"pkexec bash -lc 'systemctl disable --now rawaccel-rust.service || true; rm -f /usr/bin/rawaccel-daemon-rust /usr/bin/rawaccel-cli-rust /usr/bin/rawaccel-gui-rust /usr/bin/rawaccel-installer-rust /usr/lib/systemd/system/rawaccel-rust.service /usr/lib/udev/rules.d/99-rawaccel-rust.rules /usr/share/libinput/50-rawaccel-rust.quirks /usr/share/applications/rawaccel-rust.desktop /etc/modules-load.d/rawaccel-rust.conf /run/rawaccel-rust.sock /run/rawaccel-rust.sock.lock; udevadm control --reload-rules || true; systemctl daemon-reload || true; echo KALDIRILDI'"#.to_string();
            append_log(&buf, "$ pkexec remove ...");
            let buf2 = buf.clone(); let status2 = status.clone(); let busy2 = busy.clone();
            spawn_cmd_async(cmd, move |ok, out| {
                append_log(&buf2, &out);
                status2.set_text(if ok { "Kaldırma tamam." } else { "Kaldırma hatası." });
                busy2.set(false);
            });
        });
    }

    window.set_child(Some(&root));
    window.present();
}

# Power-LP

Lightweight native Linux desktop GUI (`eframe` / `egui` + `egui_plot`) for real-time battery wattage monitoring and hardware-level power capping.

## Architecture & Privilege Separation
- The GUI runs **unprivileged** as your regular user.
- Root privileges are only requested when applying hardware changes, by invoking `pkexec /usr/local/bin/power-lp --apply '<json>'`.
- Missing hardware paths in `/sys` (e.g., AMD vs Intel, missing keyboard backlight, no Conservation Mode) are dynamically probed at startup and gracefully hidden.

## Build & Install

### 1. System Dependencies (Debian/Ubuntu)
```bash
sudo apt install build-essential pkg-config libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev libxkbcommon-dev libssl-dev libgtk-3-dev
```
*(Optional for Wi-Fi `iw` power save: `sudo apt install iw`)*

### 2. Build Release Binary
```bash
cargo build --release
```

### 3. Install Binary & Polkit Policy
Installing to `/usr/local/bin/power-lp` and registering the Polkit policy enables `auth_admin_keep` so you are not repeatedly prompted for your password:
```bash
sudo install -Dm755 target/release/power-lp /usr/local/bin/power-lp
sudo install -Dm644 polkit/org.powerlp.pkexec.policy /usr/share/polkit-1/actions/org.powerlp.pkexec.policy
```

### 4. Run
```bash
power-lp
```

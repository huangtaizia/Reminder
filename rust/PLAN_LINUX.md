# Plan port Reminder sang Linux

**Mục tiêu:** build native Linux, giữ nguyên workflow: UI/editor, `state.json`, scheduler, tray, autostart, popup modal, icon app. Ưu tiên **X11** để đạt hành vi đầy đủ; **Wayland** hỗ trợ ở mức tốt nhất có thể do giới hạn compositor.

**Tổng thời gian dự kiến:** ~3–4 ngày cho X11 parity; +0,5–1 ngày nếu đóng gói AppImage/deb.

---

## Phase 0 — Chuẩn bị môi trường & baseline (~0,5 ngày)

- Dựng Ubuntu 22.04/24.04 VM hoặc WSLg để build/test.
- Cài deps: Rust toolchain, `build-essential`, `pkg-config`, `libgtk-3-dev`, `libayatana-appindicator3-dev`, `libxcb1-dev`, `libxkbcommon-dev`, `libvulkan-dev`, `mesa-vulkan-drivers`.
- Chụp baseline hành vi Windows để đối chiếu: state mẫu, popup, scheduler, tray.

## Phase 1 — Build cross-platform + sửa phụ thuộc Windows (~0,5–1 ngày)

- `rust/Cargo.toml`: chuyển `winreg`, `windows-sys` sang `[target.'cfg(windows)'.dependencies]`; thêm crate Linux cho X11 (`x11rb`).
- `rust/src/main.rs`:
  - `cfg` `windows_subsystem` và `init_transparent_window_class` chỉ cho Windows.
  - wgpu: Windows giữ DX12/`DxgiFromVisual`; Linux dùng Vulkan (fallback GL), không ép DX12.
- `rust/src/autostart.rs`:
  - Giữ implementation Windows dưới `cfg(windows)`.
  - Thêm Linux XDG autostart: ghi/xóa `~/.config/autostart/com.hhv.reminder.desktop`, `Exec=<exe> --autostart [--minimized]`; uptime đọc `/proc/uptime`.
- `rust/src/store.rs`: Linux dùng `$XDG_CONFIG_HOME/Reminder` (fallback `~/.config/Reminder`), giữ nguyên cấu trúc `data/state.json`.
- `rust/src/theme.rs`: bỏ hardcode `C:\Windows\Fonts`; ưu tiên font bundle trong `rust/assets/fonts` (Noto Sans/Inter có tiếng Việt), fallback font hệ thống.
- `rust/build.rs`: Windows giữ nhúng `.ico`; Linux bỏ qua `rc.exe`, chuẩn bị icon PNG + `.desktop`.
- **Xong khi:** `cargo build` + `cargo build --release` trên Linux chạy được, 0 warning.

## Phase 2 — Icon, tray, desktop integration (~0,5–1 ngày)

- Runtime window icon tiếp tục dùng `public/icon.png`.
- Kiểm tra tray Linux qua `tray-icon`/libappindicator: menu “Mở Reminder” / “Thoát”, double-click; kiểm tra trên GNOME (có AppIndicator extension) và KDE.
- Thêm `rust/packaging/linux/com.hhv.reminder.desktop` + icon theme `hicolor`; đặt `StartupWMClass` đúng.
- Đổi nhãn “Chạy khi khởi động Windows” thành nhãn phù hợp Linux (hoặc động theo OS).

## Phase 3 — Popup overlay trên Linux (~1–2 ngày, trọng tâm)

- Giữ nguyên module Windows trong `popup.rs`.
- Thêm module Linux X11 (`x11rb`):
  - Phát hiện session `XDG_SESSION_TYPE`/`DISPLAY`.
  - Lấy virtual screen + monitor chính qua RandR → overlay phủ **toàn bộ các màn hình**, thẻ căn giữa màn hình chính.
  - Window borderless override-redirect + `_NET_WM_STATE_ABOVE`, raise liên tục để luôn nổi trên mọi cửa sổ.
  - `XGrabKeyboard` để chặn Alt+Tab/Win+D; `XGrabPointer` để mọi click đều vào overlay trong khi chuột vẫn di chuyển tự do cả 2 màn hình.
  - Nhả grab đúng lúc khi ✕/Esc/hết giờ/exit; X server tự nhả nếu process chết.
  - Chặn Alt+F4; chỉ đóng bằng ✕/Esc/timeout.
- Wayland: fallback fullscreen borderless + `always_on_top`; không thể chặn Alt+Tab/click toàn cục — ghi rõ giới hạn này.
- **Xong khi:** pass checklist popup: click nền mờ không đóng, click sang app khác bị chặn, chuột đi cả 2 màn hình, Alt+Tab không chuyển cửa sổ, ✕/Esc/timeout đóng đúng.

## Phase 4 — Updater & settings cho Linux (~0,5 ngày)

- `updater.rs` / `app.rs`: không tải/ghi đè `windows.portableExe.url` trên Linux; ẩn hoặc vô hiệu hóa auto-update Windows-only; thông báo cập nhật thủ công nếu phù hợp.
- Rà các chuỗi/logic còn gắn Windows; đảm bảo `open::that` hoạt động qua `xdg-open`.

## Phase 5 — Kiểm thử & acceptance (~1 ngày)

- Build debug/release 0 warning.
- Copy `state.json` từ Windows vào `~/.config/Reminder/data/state.json`: hiển thị, sửa, lưu đúng schema.
- Test scheduler: Once/Repeat/Windowed; preview popup; queue nhiều popup.
- Test tray, toggle autostart tạo/xóa `.desktop`, đăng nhập `--autostart`.
- Test font tiếng Việt, căn giữa số giờ, icon cửa sổ/dock/taskbar.
- Test Wayland: UI/state/scheduler/popup hoạt động, ghi nhận giới hạn overlay.

## Phase 6 — Đóng gói (tùy chọn, +0,5–1 ngày)

- Tạo AppImage hoặc `.deb` + `.desktop` + icon + script cài đặt.
- Auto-update Linux để sau, cần thiết kế riêng.

---

**Rủi ro chính**

- Keyboard/pointer grab trên X11 có thể khác nhau giữa GNOME Xorg, KDE X11, Xfce → cần test thực tế và có cơ chế re-grab.
- Wayland không thể đạt 100% hành vi khóa như Windows.
- Tray Linux phụ thuộc desktop environment/extension.
- Không có môi trường Linux thật thì không thể xác nhận pass hoàn toàn.

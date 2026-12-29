# Plan port Reminder sang Linux

**Mục tiêu:** build native Linux, giữ nguyên workflow: UI/editor, `state.json`, scheduler, tray, autostart, popup modal, icon app. Ưu tiên **X11** để đạt hành vi đầy đủ; **Wayland** hỗ trợ ở mức tốt nhất có thể do giới hạn compositor.

**Tổng thời gian dự kiến:** ~4–6 ngày làm việc (có buffer 20–30% cho rủi ro X11/WM); +0,5–1 ngày nếu đóng gói AppImage/deb.

---

## Phase 0 — Chuẩn bị môi trường & baseline (~0,5 ngày)

- Ưu tiên **VM Ubuntu Xorg thật** để test hành vi overlay/grab; WSLg/WSL2 chỉ dùng để build và smoke test UI vì nó chạy Wayland + XWayland, không đại diện cho Xorg thật.
- Cài deps tối thiểu (nếu chọn tray backend `ksni`, không cần GTK/AppIndicator):
  `build-essential`, `pkg-config`, `libxcb1-dev`, `libxkbcommon-dev`, `libxkbcommon-x11-dev`, `libvulkan-dev`, `mesa-vulkan-drivers`.
  Nếu dùng backend `libappindicator` thì thêm `libgtk-3-dev`, `libayatana-appindicator3-dev`.
- Chụp baseline hành vi Windows để đối chiếu: state mẫu, popup, scheduler, tray.

## Phase 1 — Build cross-platform + sửa phụ thuộc Windows (~0,5–1 ngày)

- `rust/Cargo.toml`:
  - Chuyển `winreg`, `windows-sys` sang `[target.'cfg(windows)'.dependencies]`.
  - Thêm `x11rb` cho Linux (bật feature `randr`).
  - Linux ưu tiên tray backend **`ksni`** (pure Rust/D-Bus, không cần GTK/AppIndicator); Windows giữ backend hiện tại.
- `rust/src/main.rs`:
  - `cfg` `windows_subsystem` và `init_transparent_window_class` chỉ cho Windows.
  - wgpu: Windows giữ DX12/`DxgiFromVisual`; Linux dùng Vulkan (fallback GL), không ép DX12.
- `rust/src/autostart.rs`:
  - Giữ implementation Windows dưới `cfg(windows)`.
  - Thêm Linux XDG autostart: ghi/xóa `$XDG_CONFIG_HOME/autostart/com.hhv.reminder.desktop`, `Exec=<exe> --autostart [--minimized]`; uptime đọc `/proc/uptime`.
  - Escape/quoting `Exec` đúng Desktop Entry spec (đường dẫn có khoảng trắng).
- `rust/src/store.rs`: Linux dùng `$XDG_CONFIG_HOME/Reminder` (fallback `~/.config/Reminder`), giữ nguyên cấu trúc `data/state.json` như Electron.
- `rust/src/theme.rs`: bỏ hardcode `C:\Windows\Fonts`; bundle font Noto Sans/Inter (có tiếng Việt) trong `rust/assets/fonts` kèm license OFL, fallback font hệ thống.
- `rust/build.rs`: chỉ nhúng `.ico` khi `CARGO_CFG_TARGET_OS=windows`; Linux bỏ qua `rc.exe`, chuẩn bị icon PNG + `.desktop` ở Phase 2/6.
- **Xong khi:** `cargo build` + `cargo build --release` trên Linux chạy được, 0 warning; Windows build không hồi quy.

## Phase 2 — Icon, tray, desktop integration (~0,5–1 ngày)

- Runtime window icon tiếp tục dùng `public/icon.png`; đóng gói thêm icon PNG nhiều kích thước cho `hicolor`.
- Tray Linux qua backend `ksni`/StatusNotifierItem: menu “Mở Reminder” / “Thoát”; kiểm tra double-click/activation vì KSNI có thể chỉ báo activation click, không giống Windows.
- Thêm `rust/packaging/linux/com.hhv.reminder.desktop`; xác minh `WM_CLASS` thực tế bằng `xprop` rồi đặt `StartupWMClass`.
- Đổi nhãn “Chạy khi khởi động Windows” thành nhãn phù hợp Linux (hoặc động theo OS).

**Trạng thái (Phase 2 — xong phần code, commit riêng):**

- `rust/src/tray_support.rs`: dò tray host lúc khởi động qua D-Bus session bus (`org.kde.StatusNotifierWatcher` + property `IsStatusNotifierHostRegistered`, chờ tối đa 3 s trên thread riêng). Không có host (GNOME mặc định, WSLg…) → không tạo tray, **không ẩn cửa sổ** lúc khởi động (kể cả `--minimized`/`--autostart` + `startMinimized`), hộp thoại đóng chỉ còn “Thoát hoàn toàn”. Windows luôn có tray.
- Tray Linux: click **trái** = mở cửa sổ (KSNI không có DoubleClick; Windows giữ DoubleClick); icon tray 32 px trên Linux (20 px trên Windows).
- `app_id` = `com.hhv.reminder` (`ViewportBuilder::with_app_id`, chỉ áp dụng trên Linux — Windows không đổi để không làm đổi vị trí file persistence của eframe): egui-winit chuyển thành `WM_CLASS` class trên X11 và `app_id` trên Wayland, khớp tên file `.desktop` (`StartupWMClass=com.hhv.reminder`). Áp dụng cho cả cửa sổ chính và viewport popup.
- `rust/packaging/linux/`: `com.hhv.reminder.desktop`, `install.sh` (cài binary + `.desktop` + icon vào `~/.local` mặc định, hoặc prefix tùy ý), `icons/hicolor/{16…512}/apps/com.hhv.reminder.png` (sinh lại bằng `cargo run --example gen_hicolor_icons`). Entry autostart có `Icon=com.hhv.reminder`.
- Nhãn setting động theo OS: Linux “Chạy khi đăng nhập”.
- Đã kiểm chứng trong WSLg (có D-Bus session bus, **không** có StatusNotifierItem host): build debug/release 0 warning; log “no system tray host”; `--minimized` không ẩn cửa sổ; `xprop` cho `WM_CLASS(STRING) = "", "com.hhv.reminder"` và `_NET_WM_ICON` 128×128; `desktop-file-validate` pass cho cả `.desktop` mẫu lẫn entry autostart; `install.sh` ghi `Exec=` escape đúng với prefix chứa khoảng trắng và `$`.
- **Chưa kiểm chứng — cần desktop Linux thật (Phase 5):** tray icon hiển thị và click trái/menu “Mở Reminder”/“Thoát” hoạt động; dock/taskbar ghép icon theo `.desktop` (X11 và Wayland); giao diện hộp thoại đóng 1/2 lựa chọn (chỉ kiểm tra bằng logic và build, chưa chụp được ảnh).

## Phase 3a — Technical spike overlay X11 (~0,5–1 ngày, bắt buộc trước Phase 3)

Chứng minh trên GNOME Xorg, KDE X11, Xfce trước khi viết logic hoàn chỉnh. Chọn một trong hai hướng:

- **Hướng A — cửa sổ được WM quản lý:** borderless fullscreen + `_NET_WM_STATE_FULLSCREEN`/`_NET_WM_STATE_ABOVE`, keyboard/pointer grab. Tương thích winit/egui tốt hơn.
- **Hướng B — override-redirect:** không dựa WM, tự raise, tự quản focus. Ính bị WM can thiệp nhưng rủi ro tích hợp winit/egui cao hơn.

Kết quả spike phải trả lời: WM nào giữ được topmost, grab keyboard có chặn Alt+Tab/Win+D không, grab pointer có cho chuột đi cả 2 màn hình không, transparency cần compositor không.

## Phase 3 — Popup overlay trên Linux (~1–2 ngày, sau spike)

- Giữ nguyên module Windows trong `popup.rs`.
- Thêm module Linux X11 (`x11rb`):
  - Phát hiện session `XDG_SESSION_TYPE`/`DISPLAY`.
  - Lấy virtual screen + monitor chính qua RandR → overlay phủ **toàn bộ các màn hình**, thẻ căn giữa màn hình chính.
  - Áp dụng hướng A hoặc B đã chọn ở Phase 3a; raise liên tục để luôn nổi trên mọi cửa sổ.
  - `XGrabKeyboard` để chặn Alt+Tab/Win+D; `XGrabPointer` để mọi click đều vào overlay trong khi chuột vẫn di chuyển tự do cả 2 màn hình.
  - Xử lý grab thất bại (`AlreadyGrabbed`, `GrabNotViewable`) bằng retry/re-grab; chọn `owner_events`/event mask đúng để pop-up vẫn nhận Esc/✕.
  - Quy đổi tọa độ RandR physical pixels sang logical points của egui, xử lý HiDPI/màn hình hỗn hợp DPI.
  - Nhả grab đúng lúc khi ✕/Esc/hết giờ/exit; X server tự nhả nếu process chết.
  - Chặn Alt+F4; chỉ đóng bằng ✕/Esc/timeout.
- Wayland: fallback fullscreen borderless + `always_on_top`; không đảm bảo chặn Alt+Tab/click toàn cục. GNOME Wayland chỉ đạt mức này; một số compositor hỗ trợ layer-shell (Hyprland, Sway, KWin tùy phiên bản) có thể nâng cấp sau nhưng không nằm trong scope bản đầu.
- **Xong khi (X11):** click nền mờ không đóng, click sang app khác bị chặn, chuột đi cả 2 màn hình, Alt+Tab không chuyển cửa sổ, ✕/Esc/timeout đóng đúng.

## Phase 4 — Updater & settings cho Linux (~0,5 ngày)

- `updater.rs` / `app.rs`: không tải/ghi đè `windows.portableExe.url` trên Linux; ẩn hoặc vô hiệu hóa auto-update Windows-only; thông báo cập nhật thủ công nếu phù hợp.
- Rà các chuỗi/logic còn gắn Windows; đảm bảo `open::that` hoạt động qua `xdg-open`.

## Phase 5 — Kiểm thử & acceptance (~1 ngày)

- Build debug/release 0 warning.
- Copy `state.json` từ Windows vào `~/.config/Reminder/data/state.json`: hiển thị, sửa, lưu đúng schema.
- Test scheduler: Once/Repeat/Windowed; preview popup; queue nhiều popup.
- Test tray, toggle autostart tạo/xóa `.desktop`, đăng nhập `--autostart`.
- Test font tiếng Việt, căn giữa số giờ, icon cửa sổ/dock/taskbar.
- Acceptance tách theo session:
  - **X11:** full parity như Phase 3.
  - **Wayland:** UI/state/scheduler/popup hoạt động; ghi nhận giới hạn overlay (không bắt buộc chặn Alt+Tab/click toàn cục).

## Phase 6 — Đóng gói (tùy chọn, +0,5–1 ngày)

- Tạo AppImage hoặc `.deb` (script cài + `.desktop` + icon hicolor đã có ở Phase 2: `rust/packaging/linux/install.sh`).
- Auto-update Linux để sau, cần thiết kế riêng.

---

**Rủi ro chính**

- Keyboard/pointer grab trên X11 có thể khác nhau giữa GNOME Xorg, KDE X11, Xfce → cần test thực tế và có cơ chế re-grab.
- Override-redirect có thể xung đột với winit/egui; cần spike trước khi commit kiến trúc.
- Transparency trên X11 cần compositor; không có compositor có thể phải fallback nền tối.
- Wayland không thể đạt 100% hành vi khóa như Windows trên mọi compositor.
- Tray Linux phụ thuộc StatusNotifierItem host/desktop environment.
- Không có môi trường Xorg thật thì không thể xác nhận pass hoàn toàn.

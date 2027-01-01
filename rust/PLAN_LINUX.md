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

- Runtime window icon tiếp tục dùng `assets/icon.png`; đóng gói thêm icon PNG nhiều kích thước cho `hicolor`.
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

## Phase 3a — Technical spike overlay X11 (~0,5–1 ngày, bắt buộc trước Phase 3) — **XONG**

Chứng minh trên GNOME Xorg, KDE X11, Xfce trước khi viết logic hoàn chỉnh. Chọn một trong hai hướng:

- **Hướng A — cửa sổ được WM quản lý:** borderless fullscreen + `_NET_WM_STATE_FULLSCREEN`/`_NET_WM_STATE_ABOVE`, keyboard/pointer grab. Tương thích winit/egui tốt hơn.
- **Hướng B — override-redirect:** không dựa WM, tự raise, tự quản focus. Ính bị WM can thiệp nhưng rủi ro tích hợp winit/egui cao hơn.

Kết quả spike phải trả lời: WM nào giữ được topmost, grab keyboard có chặn Alt+Tab/Win+D không, grab pointer có cho chuột đi cả 2 màn hình không, transparency cần compositor không.

**Kết quả (kiểm trong WSL2 Ubuntu, không có desktop Xorg thật):** Xvfb `:77` 1920×1200×24 (RANDR, XTEST), WM thật **openbox / metacity / xfwm4**, có và không có compositor (`xcompmgr`), thêm ca không có WM; `xdotool`, `wmctrl`, `xprop`, `xev`, `xwd`; render Vulkan phần mềm (lavapipe). Bộ kịch bản kiểm nằm trong WSL ở `~/.cache/reminder-spike/` (`spike.sh`, `closetest.sh`, `grabtest.sh`, `xwd2png.py`).

- **Chọn Hướng A** (sau đó đổi sang **Hướng B — override-redirect** vì WM quản lý gây nháy/lệch trên Ubuntu; xem “Sửa 3 lỗi báo từ Ubuntu” ở cuối). Viewport popup của egui là cửa sổ thường do WM quản lý (`_NET_WM_STATE_ABOVE`), kích thước đúng bằng virtual screen (1920×1200), nằm trên cùng `_NET_CLIENT_LIST_STACKING`.
- **Topmost/focus:** khi app khác xin kích hoạt (`wmctrl -a xterm`), popup giữ `_NET_ACTIVE_WINDOW` và được raise lại ≤ 200 ms. Raise cả frame của WM (reparenting) qua `query_tree`.
- **Keyboard grab active thắng passive grab của WM:** giữ `XGrabKeyboard` thì Alt+Tab, Alt+F4 không có tác dụng (đối chứng: không có grab, Alt+Tab của openbox đổi cửa sổ). Phím gõ không lọt sang app khác. Vậy **không cần** fallback re-raise khi mất focus cho hotkey của WM.
- **Bẫy:** grab active chỉ gửi event cho client giữ grab. Grab bằng kết nối `x11rb` riêng → winit (kết nối khác) **không nhận phím/chuột** → Esc/✕ chết. Giải pháp đã kiểm:
  - Bàn phím: app giữ grab, đọc `KeyPress`/`KeyRelease` rồi chuyển tiếp sang cửa sổ popup bằng `SendEvent` (winit không lọc event tổng hợp ở đây) → Esc hoạt động.
  - Chuột: **không** grab bằng x11rb mà dùng `ViewportCommand::CursorGrab(Confined)` của chính winit (winit giữ grab nên vẫn nhận event). Popup phủ cả virtual screen nên chuột đi tự do tới cả 4 góc (0,0) → (1919,1199), click không sang app khác, hover và click ✕ hoạt động.
- **Retry grab:** khi client khác đang giữ keyboard grab, phím bị client đó nuốt (Esc chưa tác dụng); sau khi nhả, app lấy grab trong vòng retry 100 ms và Esc đóng bình thường.
- **Transparency cần compositor:** có compositor → nền mờ 32% thấy xuyên cửa sổ bên dưới như Windows. Không có compositor → vùng trong suốt hiển thị thành **đen đặc** (thẻ vẫn hiện đúng); chấp nhận làm fallback nền tối.
- Đạt với cả 3 WM, có/không compositor và ca không có WM: Alt+Tab chặn, Alt+F4 không đóng, click ngoài thẻ không đóng, Esc/✕ đóng, sau khi đóng phím gõ tới app khác bình thường.
- **Chưa kiểm chứng (chờ VM/desktop thật — Phase 5):** GNOME Xorg (mutter), KDE X11 (KWin), Xfce thật; **đa màn hình** (Xvfb chỉ có 1 output → mới kiểm grab không confine trên 1 màn hình); HiDPI/DPI hỗn hợp; Win+D (không có trong môi trường kiểm); timestamp 0 trong `_NET_ACTIVE_WINDOW` có được WM thật chấp nhận không (cơ chế chính vẫn là `XSetInputFocus` + raise mỗi 200 ms).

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

**Trạng thái (Phase 3 — xong phần code X11 theo Hướng A, nằm trong commit Phase 3a):**

- `rust/src/popup.rs`, module `overlay` cho `target_os = "linux"`:
  - Kết nối X riêng (`x11rb::rust_connection`) trên thread UI, chỉ bật khi app chạy backend X11 (`DISPLAY` có, `WAYLAND_DISPLAY`/`WAYLAND_SOCKET` không — khớp cách winit chọn backend).
  - `viewport_rect`: hợp các CRTC đang hoạt động của RandR (fallback kích thước screen), đổi ra egui points theo `pixels_per_point`; `primary_center`: tâm output primary (fallback CRTC đầu tiên).
  - Tìm XID popup bằng `_NET_WM_PID` + `_NET_WM_NAME == "Reminder"`, loại trừ XID cửa sổ chính (`register_main_window` qua `cc.window_handle()`); cache XID, tái xác minh mỗi 200 ms.
  - Mỗi frame: kiểm geometry (kích thước + vị trí so với virtual screen) và `GetInputFocus`; định kỳ 200 ms hoặc khi lệch: `ConfigureWindow` (vị trí, kích thước, `Above`) cho popup và frame của WM, `XSetInputFocus`, gửi `_NET_ACTIVE_WINDOW`; phát lại `GrabKeyboard` (server tự nhả grab khi cửa sổ không còn viewable).
  - Grab keyboard thất bại (`AlreadyGrabbed`, `NotViewable`) → thử lại sau 100 ms. `SendEvent` chuyển tiếp phím cho winit.
  - Chuột: `CursorGrab::Confined` qua viewport command (winit); nay chỉ gửi một lần mỗi session popup sau khi cửa sổ viewable (mỗi viewport command xin repaint ngay — xem “Sửa 3 lỗi báo từ Ubuntu”).
  - Nhả grab khi popup đóng (`unlock_cursor`) và khi thoát.
- Wayland (không X11): popup fullscreen borderless, luôn trên, không grab.
- Đã kiểm trên Xvfb như mô tả ở Phase 3a. Chưa kiểm trên desktop thật/đa màn hình.

## Phase 4 — Updater & settings cho Linux (~0,5 ngày) — **XONG**

- `updater.rs` / `app.rs`: không tải/ghi đè `windows.portableExe.url` trên Linux; ẩn hoặc vô hiệu hóa auto-update Windows-only; thông báo cập nhật thủ công nếu phù hợp.
- Rà các chuỗi/logic còn gắn Windows; đảm bảo `open::that` hoạt động qua `xdg-open`.

Kết quả:

- `model.rs`: `UpdateManifest.download_url()` trả `None` ngoài Windows; manifest nhận thêm `releaseUrl` tùy chọn (manifest tùy chỉnh). `updater.rs`: backend GitHub chỉ gắn asset `.exe` khi build Windows và luôn điền `releaseUrl = https://github.com/<repo>/releases/latest`; tách phần phân tích GitHub release thành `manifest_from_github_release` có unit test (5 test, chạy offline trên cả Windows lẫn Linux); `parse_semver` bỏ tiền tố `v/V`.
- Hộp thoại Cập nhật trên Linux: không có nút tải `.exe` kể cả khi manifest có `windows.portableExe.url`; thay vào đó là dòng cảnh báo "Bản Linux không tự tải về…" + nút "Mở trang phát hành" khi manifest có `releaseUrl`; badge cập nhật ở sidebar vẫn hoạt động (kiểm tra lúc khởi động).
- Trang Cài đặt: mô tả phiên bản theo nền tảng; toggle "Khởi động thu nhỏ" bị vô hiệu kèm ghi chú "Cần khay hệ thống (desktop này không có tray)" khi không có tray host; nhãn "Chạy khi đăng nhập" (Linux).
- `open::that`: crate `open` 5.4.5 gọi `xdg-open` trước ở Linux (rồi `gio open`, `gnome-open`, `kde-open6/5/kde-open`); trong WSL chuyển cho PowerShell (trình xử lý mặc định của Windows) trước, rồi mới tới `xdg-open`.
- Kèm theo: nút "Xóa cache" và "Đặt lại tất cả" gộp vào một thẻ "Dữ liệu ứng dụng" với hai nút nửa chiều rộng cạnh nhau (trước đây mỗi thẻ có một nút nhỏ căn giữa trên card rộng ~1100 px, mất cân đối). Người dùng chọn phương án này sau khi dựng thử 4 phương án trên app thật (ảnh ở `rust/target/ui-proposal/so-sanh-nut.png`, không commit); "Đặt lại tất cả" dùng kiểu viền đỏ (`draw_danger_outline_button`) thay cho nền đỏ đặc; dòng thông báo sau khi xóa cache căn trái cùng lề với tiêu đề.
- Bấm "Đặt lại tất cả" mở hộp thoại xác nhận ("Huỷ" kiểu viền + nút đỏ "Đặt lại tất cả"; Esc, "Huỷ" hoặc bấm nền ngoài thẻ để đóng), khác bản Electron (bản đó đặt lại ngay) — làm theo yêu cầu. Sau khi xác nhận, thẻ hiện "Đã đặt lại tất cả về mặc định."
- Đã kiểm trên Xvfb (X11, không có tray host): trang Cài đặt hiện toggle "Khởi động thu nhỏ" mờ và click không đổi `startMinimized`; click "Chạy khi đăng nhập" tạo/xóa `~/.config/autostart/com.hhv.reminder.desktop`; hộp thoại Cập nhật với manifest cục bộ `9.9.9` + `windows.portableExe.url` hiện nút "Mở trang phát hành", không có nút tải `.exe`; nguồn GitHub thật (`2.0.0`) báo "mới nhất"; click "Xóa cache" hiện thông báo dưới nút; mở hộp thoại xác nhận rồi đóng bằng Esc/"Huỷ"/bấm nền ngoài thẻ giữ nguyên state; bấm nút đỏ đưa state về mặc định và xóa file autostart. Build debug/release 0 warning trên Windows và Linux; 5 unit test pass.
- **Chưa kiểm chứng (cần desktop thật — Phase 5):** click "Mở trang phát hành" mở trình duyệt qua `xdg-open` (không bấm trong WSL vì crate sẽ chuyển cho PowerShell trên desktop Windows); trạng thái có tray host để toggle "Khởi động thu nhỏ" bật/tắt được.

## Phase 5 — Kiểm thử & acceptance (~1 ngày) — **xong phần kiểm được trong WSL2 (headless)**

- Build debug/release 0 warning.
- Copy `state.json` từ Windows vào `~/.config/Reminder/data/state.json`: hiển thị, sửa, lưu đúng schema.
- Test scheduler: Once/Repeat/Windowed; preview popup; queue nhiều popup.
- Test tray, toggle autostart tạo/xóa `.desktop`, đăng nhập `--autostart`.
- Test font tiếng Việt, căn giữa số giờ, icon cửa sổ/dock/taskbar.
- Acceptance tách theo session:
  - **X11:** full parity như Phase 3.
  - **Wayland:** UI/state/scheduler/popup hoạt động; ghi nhận giới hạn overlay (không bắt buộc chặn Alt+Tab/click toàn cục).

**Trạng thái:**

Môi trường kiểm: WSL2 Ubuntu, **không có desktop Linux thật**. Toàn bộ kiểm thử UI chạy headless — X11: `Xvfb :77` 1920×1200 + openbox; Wayland: weston 14 (backend X11, chạy trong Xvfb). Kiểm thử **không** đụng dữ liệu thật: không dùng file state của Windows, không chạy popup Windows trên desktop thật; dữ liệu là fixture tự tạo cùng schema, đặt trong `XDG_CONFIG_HOME` tạm (`~/.cache/reminder-spike/cfg-*`). Script kiểm nằm trong WSL ở `~/.cache/reminder-spike/` (`x11reg.sh`, `x11dbg.sh`, `wl6.sh`, `tray1-4.sh` và `wltray.sh` với watcher giả `snw.py`, …).

- **Build:** debug + release, 0 warning, trên cả Linux và Windows. Chỉ binary debug Linux được chạy thật; bản release mới chỉ build. Toàn crate vốn không theo `rustfmt` (nhiều diff ở code cũ) nên chỉ định dạng file mới `popup_host.rs`.
- **Unit test:** 45 test pass trên Linux, 38 trên Windows (`popup_host` chỉ build trên Linux). Test không chạm dữ liệu thật: `store.rs` có đường dẫn dữ liệu riêng cho test (`TEST_USER_DATA_DIR`, chỉ trong `cfg(test)`), mỗi test ghi vào thư mục tạm (`Sandbox`); scheduler nhận `reschedule_all_at(state, now)` để mô phỏng thời gian.
  - `scheduler.rs` (16): interval (bắn sau khoảng cách rồi tự đặt lại; khoảng cách dưới 1 phút nâng lên 1 phút), daily (lần kế tiếp rồi hôm sau), once (bắn đúng giờ đã lưu rồi tự tắt; giờ đã qua hoặc chưa có giờ thì lấy lần kế tiếp), windowed (điểm lưới kế tiếp, chờ khung giờ mở, ngoài khung giờ sang ngày kế, chỉ thứ được chọn, khung giờ không dùng được thì không lên lịch, bắn đúng điểm lưới không lặp, không bắn tại giờ kết thúc, kiểu once bắn ở điểm kế tiếp rồi tự tắt), công tắc chính tắt hoặc reminder tắt thì không lên lịch, nhiều reminder đến hạn bắn theo thứ tự lịch và chỉ khi đến hạn.
  - `popup.rs` (5): hàng đợi hiện lần lượt; đóng sau `displayMs` rồi mở popup kế; `displayMs` giữ trong 1 phút–1 ngày; xem trước thay popup đang hiện và bỏ hàng đợi; đếm ngược làm tròn lên giây kế.
  - `popup_host.rs` (7): helper chỉ khởi động bằng `--popup <job>`; helper chạy khi có popup active; helper thoát → đóng popup đó và popup kế hiện bằng helper mới; helper thoát sau khi popup đã đổi thì không đóng gì; helper không khởi động được thì không thử lại cho cùng popup; dừng host thì dừng helper; job giữ thời gian hiển thị còn lại.
  - `store.rs` (7): tên trường khớp file mà bản Electron đọc; trường tùy chọn rỗng không ghi vào file; file do Electron ghi đọc được; file hỏng/không rõ ràng → về mặc định; `upsert`; patch settings; đặt lại. `model.rs` (5) và `updater.rs` (5): như Phase 4.
- **Khác biệt so với Electron (cố ý):** `nextWindowedCandidateAt` của Electron trả về chính `now` khi `now` nằm đúng điểm lưới, rồi đặt lại cùng slot đó sau 1 ms (bắn lặp). Bản Rust luôn lấy điểm lưới **sau** `now` (`elapsed / interval + 1`).
- **UI/state trên X11:** fixture 3 kiểu lịch (interval, once, windowed T2–T6 9:00–17:00) hiển thị đúng ở danh sách; bật/tắt reminder và công tắc chính ghi `state.json` đúng schema; editor lưu `type: windowedInterval`; icon cửa sổ (`_NET_WM_ICON` 128×128), `WM_CLASS(STRING) = "", "com.hhv.reminder"`, `_NET_WM_NAME "Reminder"` khớp `StartupWMClass`; chữ tiếng Việt (Noto Sans đi kèm) hiển thị đúng trong ảnh chụp, kể cả trong popup (tiêu đề, tin nhắn, dòng “Esc hoặc ✕ để đóng”); đồng hồ và đếm ngược của popup thẳng hàng với tin nhắn như thiết kế. Icon dock/taskbar không kiểm được (không có panel thật).
- **Tray (watcher giả `snw.py` trên bus của WSL):** item, tooltip và menu đúng; toggle “Khởi động thu nhỏ” bật/tắt được; hộp thoại đóng có 2 lựa chọn; “Thu nhỏ vào khay” → hiện lại từ menu; menu “Thoát” thoát sạch; `--autostart` + `startMinimized` khởi động ẩn (X11, `tray3.sh`). Trên Wayland (weston + watcher giả, `wltray.sh`): “Chạy dưới khay hệ thống” đưa cửa sổ ra khỏi màn hình, app sống tiếp, menu “Thoát” thoát sạch; `--autostart` + `startMinimized` không hiện cửa sổ; không warning. Chưa kiểm với host thật (xem cuối mục).
- **Regression X11 (`x11reg.sh`):** popup 1920×1200 tại (0,0), `_NET_WM_STATE_ABOVE`, là cửa sổ active (mô tả thời Hướng A; nay là override-redirect, không `_NET_WM_STATE`, WM không coi là active — xem “Sửa 3 lỗi báo từ Ubuntu”), không có tiến trình helper; Alt+Tab, Alt+F4 và click ngoài thẻ không đóng; Esc đóng và trả focus về cửa sổ chính; reminder đã chạy được ghi `enabled: false` đúng; “Xem trước” từ editor mở popup; ✕ đóng, mở lại được ngay; tự đóng sau `displayMs` (đo 58–60 s với `displayMs` 60 s); không panic, không lỗi trong log.
- **Lỗi winit 0.30 (X11/XI2) phát hiện ở regression, đã khắc phục trong app:** sau khi popup đóng, cửa sổ chính nhận vị trí con trỏ qua sự kiện vào (XI_Enter) nhưng winit không ghi nhớ vị trí đó; sự kiện chuyển động (XI_Motion) về đúng pixel nơi con trỏ đứng trước khi mở popup bị bỏ qua vì trùng vị trí winit đã ghi nhớ → egui không nhận `PointerMoved`, lần click sau mang toạ độ nơi đóng popup (toạ độ ✕). Chuột thật di chuyển liên tục nên gần như không gặp; đầu vào tổng hợp (xdotool, remote desktop) gặp 100%. Sửa: `popup::after_popup()` gọi mỗi frame của cửa sổ chính; khi cửa sổ popup đã biến mất và con trỏ đang nằm trên cửa sổ chính thì dịch con trỏ 1 px rồi đưa về chỗ cũ (`XWarpPointer`) để winit ghi nhận vị trí thật. Kiểm bằng `x11dbg.sh`: cả 7 biến thể (di chuột thêm, click 2 lần, chờ 3 s, nhấn phím, click chỗ khác, mất/nhận lại focus) đều mở lại được popup xem trước ngay sau khi đóng bằng ✕.
- **Wayland (weston headless, `wl6.sh`):** app khởi động không lỗi; popup hiện bằng tiến trình helper (helpers = 1); thanh tiến trình đổi pixel sau 1,5 s (không đứng hình); Esc → popup biến mất trong ~0,5 s, helper thoát, cửa sổ chính hiện lại; `state.json` ghi `enabled: false` cho reminder once đã chạy; popup hiện được cả khi cửa sổ chính đã thu nhỏ; ✕ đóng; popup kế tiếp hiện bằng helper mới; tự đóng đúng `displayMs`; không panic, không lỗi helper, không lỗi weston.

**Popup Wayland = tiến trình helper (`rust/src/popup_host.rs`).** Viewport immediate không dùng được trên Wayland: compositor có thể không gửi frame callback cho cửa sổ bị che hoặc bị thu nhỏ mà không báo occlusion (weston làm vậy), winit không có `RedrawRequested`, eframe chỉ chạy logic cho viewport đó, còn egui vẽ mọi viewport trong lượt vẽ của cửa sổ chính → popup đóng băng ở frame đầu khi phủ kín cửa sổ chính, và không bao giờ hiện khi cửa sổ chính thu nhỏ. Vì vậy:

- App chính vẫn giữ `PopupState` trong `SharedPopup`. `PopupHost` (gọi trong `logic()`) khởi động tiến trình helper `reminder --popup <job.json>` cho popup active, dừng nó khi không còn gì để hiện và coi helper đã thoát là popup bị đóng (nếu vẫn đang hiện reminder đó).
- Helper là `eframe::run_native` riêng (`PopupWorker`), vẽ bằng `draw_popup` (chung với Windows/X11), tự đóng bằng `ViewportCommand::Close`. Nó nhận job (config + thời gian hiển thị còn lại) qua file tạm trong thư mục temp (`reminder-popup-<pid>-<uuid>.json`, xóa ngay sau khi đọc) nên có bộ đếm riêng và kết thúc cùng lúc với bộ đếm của app chính; không chạm `state.json`.
- Chọn tiến trình thay vì thread để không có hai event loop / hai egui Context (accesskit, wgpu) trong một tiến trình, và để lỗi GPU của helper không làm app chính sập. X11 và Windows giữ viewport immediate (`render_popup`).
- Trên Wayland, winit không cho ẩn cửa sổ (`Visible` bị bỏ qua) và cũng không cho app đưa một cửa sổ đã thu nhỏ trở lại. Nên “Chạy dưới khay hệ thống” và khởi động thu nhỏ chỉ **thu nhỏ** cửa sổ (`Minimized(true)`; lúc khởi động thì gửi sau 0,5 s, khi cửa sổ đã được map) và cửa sổ vẫn giữ nội dung; đưa cửa sổ trở lại là việc của compositor (taskbar/overview/Alt+Tab) — mục “Mở Reminder” trong tray không khôi phục được cửa sổ đã thu nhỏ. Trên weston: thu nhỏ OK (kiểm bằng `wltray.sh`), “Mở Reminder” đúng là không khôi phục; chưa kiểm với tray host thật.

**Chưa kiểm chứng (cần VM/desktop Linux thật; các mục “Chưa kiểm chứng” ở Phase 2/3a/4 vẫn mở):** GNOME Xorg (mutter), KDE X11 (KWin), Xfce thật; **đa màn hình** (overlay phủ cả virtual screen, thẻ căn giữa màn chính, chuột đi giữa các màn) và **HiDPI**/DPI hỗn hợp; Win+D; tray với host thật (icon, click, menu, dock/taskbar ghép icon theo `.desktop`) trên X11 lẫn Wayland; `xdg-open` thật; Wayland trên compositor thật (Mutter/KWin: mức luôn nổi, focus, đóng bằng Esc); popup Windows trên desktop thật (nhánh code giữ nguyên, chỉ build + unit test).

## Phase 6 — Đóng gói `.deb` — **xong phần kiểm được trong WSL2**

- Tạo `.deb` bằng `rust/packaging/linux/build-deb.sh` (script cài + `.desktop` + icon hicolor của Phase 2 vẫn giữ nguyên để cài tay).
- Auto-update Linux để sau, cần thiết kế riêng.

**Đã làm:**

- `build-deb.sh` build release rồi đóng gói bằng `fakeroot dpkg-deb --root-owner-group` (không cần root) thành `target/dist/reminder_<phiên bản>-1_amd64.deb`; phiên bản và mô tả lấy từ `Cargo.toml`, `Maintainer` từ tác giả commit cuối (`DEB_MAINTAINER` ghi đè), mức glibc thấp nhất đọc từ phiên bản symbol của chính binary (`objdump`) nên `Depends` luôn khớp bản build.
- Gói gồm `/usr/bin/reminder`, `com.hhv.reminder.desktop`, 11 icon hicolor, `/usr/share/doc/reminder/` (`copyright`, `THIRD-PARTY-NOTICES.gz`, `changelog.Debian.gz`) và `DEBIAN/{control, md5sums, postinst, postrm}`; `postinst`/`postrm` làm mới cache menu/icon khi có công cụ, và ghi vào đúng root khi dpkg chạy không chroot (`DPKG_ROOT`).
- `Depends`: `libc6 (>= …)` và các thư viện app nạp lúc chạy bằng `dlopen` chứ không link (`libxcb1`, `libx11-6`, `libxcursor1`, `libxi6`, `libxkbcommon-x11-0`, `libwayland-client0`, `libwayland-cursor0`, `libwayland-egl1`, `libfontconfig1`, `libegl1`, `libvulkan1`); `Recommends: mesa-vulkan-drivers`.
- Giấy phép: `deb/copyright` (định dạng Debian) ghi Apache-2.0 cho mã nguồn — lấy theo file `LICENSE` ở gốc repo (bản `2027-01-02`, repo chỉ còn bản Rust: phần Electron đã gỡ khỏi nhánh `dev`, vẫn còn trong lịch sử git). Noto Sans (OFL-1.1) và `tray-icon` vendored (MIT/Apache-2.0) có đủ văn bản. `deb/third_party.py` sinh `THIRD-PARTY-NOTICES` liệt kê 309 crate được link vào binary cùng 204 văn bản giấy phép (mỗi văn bản chỉ in một lần).
- Mức glibc: build thường bằng toolchain của Ubuntu 26.04 → `libc6 (>= 2.43)`, chỉ cài được trên distro có glibc cùng thế hệ trở lên. `--glibc 2.31` (cần `cargo-zigbuild` + `zig` trong `PATH`; trong WSL đặt ở `~/.cache/reminder-zig`, không cài vào hệ thống) → `libc6 (>= 2.30)`, cài được trên Debian 11 / Ubuntu 20.04 trở lên. Thư mục `rust/.gitattributes` giữ LF cho `*.sh`, `*.desktop` và các file trong `deb/`, vì checkout Windows với `core.autocrlf` sẽ làm hỏng script và `postinst`.

**Trạng thái kiểm (`debcheck.sh`, dùng binary release nằm trong gói, cả hai biến thể trừ khi ghi khác):**

- Metadata gói, quyền file (755 cho script và binary, 644 cho file thường), 16 file khớp `md5sums`, `desktop-file-validate` không báo lỗi.
- Cài giả lập vào thư mục tạm bằng `fakeroot dpkg --instdir --admindir` (WSL không có sudo): unpack → configure (`postinst` chạy, ghi `mimeinfo.cache` và icon cache vào root vừa cài) → remove → purge; trạng thái trong database dpkg đúng ở từng bước, file biến mất sau remove/purge. `apt-get install -s` giải được phụ thuộc trên Ubuntu 26.04.
- Binary trong gói chạy trên Xvfb/openbox: popup phủ 1920×1200, `WM_CLASS` đúng, luôn trên cùng, Alt+F4 không đóng, Esc đóng và ghi `state.json`; trên weston: popup hiện bằng một tiến trình helper rồi thoát sau Esc. Không lỗi trong log.
- Bản `--glibc 2.31`: kiểm tra cập nhật lúc khởi động đi qua HTTPS tới GitHub API và trả về "phiên bản mới nhất 2.0.0" → TLS (aws-lc-rs build bằng zig) hoạt động.
- Chưa kiểm: `apt install`/`dpkg -i` thật trên desktop (cần root), cài trên Debian 11/Ubuntu 20.04 thật, nâng cấp giữa hai bản gói, lintian, icon/menu hiển thị trong desktop thật, AppImage.

## Sửa 3 lỗi báo từ Ubuntu (sau Phase 6)

Lỗi báo trên Ubuntu: (1) nền dim **nháy trên màn phụ** khi popup xuất hiện; (2) popup có lúc hiện “ngoài phạm vi màn hình” thay vì giữa màn chính; (3) “có tỉ lệ treo gây quá tải máy”.

**Nguyên nhân và cách sửa**

1. **Nền dim nháy / popup lệch màn (X11).** Popup là cửa sổ thường do WM quản lý (Hướng A): WM có thể di chuyển, đổi kích thước, trang trí hoặc biến cửa sổ phủ gần hết một màn thành cửa sổ fullscreen *của màn đó* (mất dim trên các màn khác). Giờ popup là cửa sổ **override-redirect** (Hướng B): tạo ở trạng thái chưa map (`with_override_redirect(true).with_visible(false)`), map đúng một lần ở frame đầu — sau khi frame đã vẽ với đúng kích thước và vị trí — bằng `Visible(true)` trong `render_popup`. Không WM quản lý nó nên không WM nào di chuyển/resize/fullscreen nó; app tự đặt geometry theo virtual screen RandR (cache 1 s), tự raise khi có cửa sổ khác map/restack (chỉ chọn `SUBSTRUCTURE_NOTIFY` trên root trong lúc popup mở), và chỉ focus/`grab_keyboard`/`CursorGrab(Confined)` khi cửa sổ đã `VIEWABLE`. Vị trí lấy từ `translate_coordinates(popup, root)`, kích thước từ `get_geometry`, trạng thái map từ `get_window_attributes`. Tìm XID popup bằng `_NET_WM_PID` + tên, loại trừ XID cửa sổ chính.
   - Lỗi thật tìm thấy qua unit test hình học: `Layout::from_outputs` lấy output **đang bật** đầu tiên (`.find(active)`), không phải output đầu trong danh sách; thẻ được căn giữa output **primary** của RandR (fallback: CRTC đang bật đầu tiên).
2. **Popup ngoài màn (Wayland).** Compositor tự chọn output cho một cửa sổ fullscreen (nơi con trỏ hoặc cửa sổ đang focus). Process chính dò màn chính qua D-Bus `org.gnome.Mutter.DisplayConfig.GetCurrentState` (connector của logical monitor có cờ primary) trên thread nền (timeout 3 s), đổi tên connector thành index trong danh sách `wl_output` theo thứ tự registry (thread riêng, giữ proxy để nhận event `Name`), truyền `PopupJob.monitor` (serde default 0), helper mở cửa sổ bằng `with_monitor(idx)`. Mọi lỗi → index 0. Ngoài GNOME (Mutter) không có khái niệm primary → dùng output đầu.
3. **Quá tải máy.** egui 0.38 thực hiện `request_repaint_of` (xin repaint **ngay**) sau *mỗi* `send_viewport_cmd`. App gửi `RequestPaintWhileHidden` mỗi pass ở 3 chỗ (`logic()` và `ui()` của cửa sổ chính) và `CursorGrab(Confined)` mỗi frame trong `popup_frame_setup`, và trên Wayland `Visible(true)` mỗi frame (không có session X11 nên `enforce_popup` luôn trả `true`) → cửa sổ chính lặp full-rate vô hạn, render bằng llvmpipe → ~450–570% CPU. Sửa: `RequestPaintWhileHidden` chỉ khi popup active mà cửa sổ popup chưa tồn tại (`popup_viewport_alive`), `CursorGrab` một lần mỗi session (sau khi viewable), `Visible(true)` một lần mỗi session khi không có X connection (`SHOW_PENDING`, đặt lại ở `release`); popup xin frame theo `repaint_delay` (full-rate trong intro ~450 ms, 100 ms khi còn ≤10 s, không thì 250 ms); `logic()` không xin repaint khi popup đang mở.
   - Đo trên WSL2 (Xvfb 1920×1200, render phần mềm; % của một nhân): bản cũ ~450% (debug) / 565% (release) trong suốt thời gian popup; bản mới 67–80% (release, ổn định) và ~100% gồm intro; debug 67–70%; cửa sổ chính rảnh 0%. Helper Wayland: 28–33% (debug), main 0%. Trên máy có GPU, phần còn lại sẽ nhỏ hơn nhiều.

**Đã kiểm headless (WSL2, cùng môi trường Phase 5; script trong `~/.cache/reminder-spike/`)**

- `x11reg.sh` (openbox): popup override-redirect 1920×1200 tại (0,0), không có `_NET_WM_STATE` (WM không quản lý); Alt+Tab/Alt+F4/click ngoài không đóng; Esc/✕/timeout đóng; preview; không panic. Ảnh chụp: thẻ giữa màn, nền đen đặc (không compositor — như đã biết), text tiếng Việt, đếm ngược, progress bar.
- `focus1.sh` (openbox, metacity, không WM): popup cầm focus X khi mở; sau khi đóng bằng Esc/✕ (kể cả khi con trỏ ở ngoài cửa sổ chính) focus và cửa sổ active trở về cửa sổ chính với openbox/metacity (WM tự fallback focus); không WM thì focus về PointerRoot như trước khi mở (không có gì để trả).
- `x11min.sh` (openbox): cửa sổ chính thu nhỏ **trước** khi reminder bắn → popup vẫn hiện (eframe vẽ Full pass cho cửa sổ ẩn theo thời hạn repaint), progress bar tiếp tục đổi (362 pixel mẫu/2,5 s), Esc đóng; khôi phục cửa sổ chính rồi mở preview bình thường.
- `x11dbg.sh` (7 biến thể preview), `x11pv.sh`, `tray3.sh`, `wltray.sh`: đạt như Phase 5.
- `wl6.sh` (weston 14): helper hiện, progress bar đổi sau 1,5 s (không đứng hình), Esc/✕/timeout đóng, main minimized vẫn hiện.
- `wlmon.sh` (weston 2 output 800×600, helper chạy trực tiếp với job tay): job `monitor: 1` chỉ dim + thẻ trên `screen1`, job `monitor: 0` chỉ trên `screen0`.
- `cpu1.sh`, `cpuwl.sh`: số đo ở trên. (Instrument đếm frame/tìm thủ phạm `TEMP-FRAMES` chỉ dùng tạm, đã gỡ.)
- Build debug/release 0 warning, `cargo test` 52/52 (Linux) và 39/39 (Windows), rustfmt cho file mới.

**Chưa kiểm chứng (vẫn cần desktop Linux thật)**: compositor thật (GNOME/KWin/Xfce) — frame đầu được map sau khi vẽ, nền dim trong suốt; đa màn hình thật với RandR (virtual screen, primary, thẻ giữa màn chính, focus giữa hai màn); GNOME Wayland thật (dò primary qua D-Bus trên Mutter thật); CPU trên máy có GPU; KWin/Sway/Hyprland (không có D-Bus Mutter → popup ở output đầu).

## Sửa lỗi thanh progress bar (báo từ Ubuntu)

Lỗi báo: khi popup hiện, thanh progress bar không full đủ bề rộng popup; thời gian chạy một lúc (3–4 s) rồi thanh mới bắt đầu rút ngắn lại.

**Nguyên nhân**

1. **Thanh bị cắt ở ~87 % (lỗi vẽ, ảnh hưởng cả Windows).** Trong `draw_popup`, phần clip theo mép dưới bo góc của thẻ (`rounded_rect_coverage` ... `[0, 0, 17, 17]`) cho **cả track lẫn fill** dùng `inner_w` — bề rộng cột chữ (thẻ 480 pt − 2 viền − 2×28 lề = 422 pt) — thay vì bề rộng bên trong thẻ (`card_w − 2·border` = 478 pt = bề rộng track). Fill vì vậy bị cắt cứng tại 721 + 422 = 1143 px (thực tế ~1137 px do cung bo góc 17), tức ~87 % chiều dài thanh; gradient bên trong vẫn co lại theo `frac` nên mắt thấy thanh **đứng yên** cho tới khi `frac` < 87 % (13 % thời gian hiển thị: ~8 s với `displayMs` 60 s), rồi mới ngắn lại. Bằng chứng: ảnh chụp Xvfb ở +0,06 s và +3,1 s đều có fill kết thúc tại x≈1136 trong khi màu gradient tại cùng x đậm dần (bị nén lại). Sửa: hàm `bar_clip_coverage(x, y, bar_w, inner_h, progress_h)` dùng `bar_w = card_w − 2·border` cho cả track và fill; unit test `the_card_clip_keeps_a_full_progress_bar_uncut` (điểm giữa thanh tại x = 422…452 phủ kín; mép phải vẫn bo theo góc thẻ; clip theo cột chữ cũ cắt < 0,5).
2. **Vòng quét cửa sổ X11 (chậm frame đầu).** `Session::locate_popup` duyệt cây cửa sổ X **4 tầng** từ root, mỗi cửa sổ một round-trip; trên desktop thật hàng nghìn cửa sổ → hàng giây, chạy trong `popup_frame_setup` **trước** frame đầu. Sửa: popup là override-redirect nên luôn là con trực tiếp của root → chỉ hỏi các con trực tiếp của root, duyệt ngược từ đỉnh stack (cửa sổ vừa raise), vẫn ưu tiên XID đã cache.
3. **Mốc thời gian hiển thị.** `start_at_ms` (lúc reminder bắn) là mốc của cả đếm ngược lẫn thanh, nên mọi thời gian cửa sổ chậm hiện đều bị trừ vào thời gian hiển thị. Thêm `ActivePopup.shown_at_ms`: `PopupState::mark_shown(now)` đặt một lần ở frame **sau** frame đã map cửa sổ (`render_popup` gọi khi `popup_frame_setup` trả false; helper Wayland như vậy; Windows không đổi vì `enforce_popup()` luôn false → frame 1), chỉ khi chưa hết giờ; `elapsed_ms`/`deadline_ms`/`tick`/`next_deadline_ms`/`draw_popup`/`render_popup`/`PopupJob::new` dùng mốc này; intro (fade, card_in) vẫn theo `start_at_ms` để không chớp. Trên Wayland, tiến trình chính không tự `tick` popup helper đang hiện (`PopupHost::is_showing()`): chỉ ép đóng helper quá hạn `HELPER_GRACE_MS` = 15 s (`tick_with_grace`) và khi đó ngủ tối thiểu `HELPER_POLL_MS` = 250 ms mỗi lần thức (tránh vòng lặp dày khi deadline đã qua); helper tự kết thúc theo đồng hồ của chính nó.

**Đã kiểm headless (WSL2)**

- `cargo test`: 56/56 (Linux), 43/43 (Windows) — thêm 4 test: đếm ngược/thanh reset theo `mark_shown` (một lần, không hồi sinh popup đã hết giờ), `tick_with_grace`, `PopupJob::new` theo mốc shown, clip thanh. Build debug/release 0 warning.
- `x11busy.sh` (Xvfb :77 + openbox + ~14 700 cửa sổ X thêm): bản trước (`reminder-before-scanfix`): popup hiện sau 0,08 s nhưng thanh **86,6 %** lúc +0,05 s và vẫn **86,6 %** lúc +3,09 s (đứng yên — đúng lỗi user báo); bản mới: **98,3 %** lúc +0,06 s (mép phải bo theo góc thẻ thành 17 pt) và **94,8 %** lúc +3,10 s (= 1 − 3,1/60) → thanh đầy và rút ngay. Trên Xvfb, bản cũ chỉ chậm 0,08 s so với 0,12 s của bản mới (X server cục bộ trong WSL trả lời rất nhanh), nên chưa đo được độ trễ hàng giây như desktop thật; sửa vòng quét là để loại nguyên nhân đó.
- `x11reg.sh`, `x11min.sh`, `wl6.sh`, `wlmon.sh`: đạt như trên (Esc/✕/timeout, focus trả về, main thu nhỏ vẫn hiện, helper không sót, không panic). `cpuwl.sh release`: helper 44–48 %, main 0 %; `cpu1.sh openbox release`: main rảnh 0 %, popup 97 % gồm intro / 73 % ổn định (llvmpipe).
- Gói `.deb` build lại (zig glibc 2.31, `libc6 (>= 2.30)`), `debcheck.sh` **28/28**: sửa kiểm override-redirect (`Override Redirect State` — trước đây sai hoa/thường nên luôn fail), thêm kiểm thanh progress lúc popup hiện: 98,3 % bề rộng trong thẻ. Bản trong `rust/target/dist/` và `~/.cache/reminder-target/dist-zig/` giống nhau.

**Chưa kiểm chứng**: desktop thật nhiều cửa sổ/nhiều màn (độ trễ frame đầu, vị trí thanh sau khi sửa), so sánh trực quan với bản Windows/Electron, GNOME Wayland thật (đồng hồ helper + grace 15 s).

## Sửa lỗi báo từ Ubuntu — đợt 2 (Alt+Tab, màn phụ, giật thanh, dock khi ẩn khay)

Lỗi báo trên Ubuntu (GNOME Wayland): (1) khi popup hiện, Alt+Tab vẫn chuyển sang cửa sổ khác; (2) trên màn phụ vẫn click/thao tác được; (3) thanh progress bar giật cục; (4) ẩn xuống khay hệ thống thì dock vẫn hiện icon kèm dấu chấm như đang mở cửa sổ.

**Nguyên nhân và cách sửa**

1. **Alt+Tab và màn phụ (Wayland).** Helper trước đây chỉ là một cửa sổ fullscreen bình thường trên màn chính: compositor vẫn xử lý phím tắt toàn cục của nó (Alt+Tab), và các màn khác không có gì che nên vẫn thao tác được.
   - Mỗi màn hình có một helper fullscreen riêng: màn chính (primary) vẽ thẻ + nền dim, các màn phụ chỉ dim (`PopupJob.card = false`) — click trên màn phụ rơi vào helper dim (bị bỏ qua, không đóng popup, không tới app bên dưới). Số output lấy từ registry `wl_output` (kết hợp `PopupJob.monitor` đã có), job mang thêm `card`.
   - Mỗi helper xin `zwp_keyboard_shortcuts_inhibit_manager_v1.inhibit_shortcuts` cho chính `wl_surface` của winit (lấy qua `raw-window-handle` trong `CreationContext`) trên mọi `wl_seat`; các object Wayland được tạo trên `wl_display` của winit bằng `Backend::from_foreign_display` / `ObjectId::from_ptr` (không mở connection thứ hai cho surface), giữ trong `ShortcutGuard` suốt thời gian cửa sổ hiện. Chỉ xin khi cửa sổ đã có focus (`ctx.input(|i| i.focused)`) vì inhibitor chỉ có hiệu lực trên surface đang focus và GNOME chỉ hỏi quyền cho cửa sổ đang focus.
   - GNOME hỏi “Allow inhibiting shortcuts” lần đầu một app có `.desktop` xin inhibitor rồi nhớ câu trả lời qua PermissionStore (nhờ `com.hhv.reminder.desktop`, `StartupWMClass`/`app_id` đã có); thiếu `.desktop` sẽ hỏi mỗi lần. Nếu compositor không có protocol hoặc người dùng từ chối, popup vẫn hiện và chỉ còn Alt+Tab do compositor xử lý.
   - Đọc event `active`/`inactive` của inhibitor bằng `EventQueue::dispatch_pending` trên queue riêng (không đọc socket, không lấy mất event của winit) và log `inhibitor active on N of M seat(s)` để biết compositor đã bật inhibitor hay chưa.
   - Đã bỏ `xdg_activation` (không dùng để focus helper nữa; compositor tự focus cửa sổ fullscreen mới) và bỏ feature `staging` của `wayland-protocols`. Không dùng grab/ClipCursor/DLL; Wayland vẫn là mức hỗ trợ tốt nhất có thể.
2. **Giật progress bar / CPU.** Helper vẽ lại quá thưa (chu kỳ 250 ms, hoặc 100 ms khi còn ≤10 s) nên thanh nhảy từng nấc; ảnh nền gradient còn bị lượng tử hoá theo bước lớn.
   - `repaint_delay`: trong intro (fade ~450 ms) xin vẽ mỗi frame (không đặt delay), sau đó `Some(33 ms)` (~30 fps) cho thẻ chính; gradient seed được lượng tử hoá mịn hơn.
   - Helper dim (`card = false`) không cần 30 fps: full rate trong intro, sau đó một timer duy nhất tại `remain_ms` (`request_dim_repaint`).
   - Vòng poll helper trong app/service kẹp trong khoảng 25..`HELPER_POLL_MS` (250 ms) để không thức dày khi gần deadline.
3. **Dock vẫn hiện icon/dấu chấm khi ẩn khay (Wayland).** Wayland/winit không thể ẩn hay rút cửa sổ khỏi compositor: cửa sổ còn tồn tại (dù minimize) thì dock/taskbar vẫn có icon và dấu chấm “đang mở”. Chỉ đóng hẳn cửa sổ mới mất icon. Vì vậy trên Wayland **có tray host**, app tách thành hai tiến trình:
   - **Service** (`reminder --service`, không cửa sổ): giữ tray icon (`ksni`), scheduler, `SharedPopup` + `PopupHost` + helper, nhận IPC, mở/đóng tiến trình cửa sổ. Service tạo tray trước rồi mới bind socket (nếu tray lỗi thì không có service mồ côi).
   - **Cửa sổ** (eframe): hoặc tiến trình được service spawn bằng `--ui`, hoặc lần chạy thường tự gọi `ensure_running()` rồi `register_ui()`. Chỉ UI, không tray/scheduler/popup host riêng. “Chạy dưới khay hệ thống” → `quitting = true` + `ViewportCommand::Close`: tiến trình thoát, winit destroy toplevel → dock mất icon/dấu chấm. Tray click trái / menu “Mở Reminder” → service gửi `SHOW` tới UI đang chạy hoặc spawn `--ui` mới; “Thoát” → gửi `QUIT` rồi dừng service (dọn tray, socket, helper, tiến trình con).
   - Khởi động ẩn (`--autostart` + `startMinimized`): launcher chỉ khởi động service rồi thoát, không tạo cửa sổ nào.
   - IPC: Unix socket `$XDG_RUNTIME_DIR/reminder-<fnv64(user_data_dir)>.sock` (fallback temp nếu đường dẫn quá dài), quyền 0600; lock `reminder-<hash>.lock` bằng `flock(LOCK_EX|LOCK_NB)` chống hai service; giao thức dòng lệnh đơn giản (`UI <pid>` → `ok`/`busy`, `PREVIEW <config json>`, `STATE`; service → UI: `SHOW`, `STATE`, `QUIT`).
   - State dùng chung an toàn: `store.rs` thêm `StateLock` (`flock` trên `<data>/state.lock`), file tạm duy nhất `state.json.<pid>.<uuid>.tmp`, `state_stamp()` (mtime + size); `read_state_locked`/`write_state_locked`; UI và service tự reload khi stamp đổi và service gửi `STATE` khi service tự sửa state (lưu `lastVersion`, reminder one-shot bắn).
   - X11 và Wayland **không có tray host** giữ nguyên kiến trúc một tiến trình (UI standalone, popup viewport immediate trên X11 / helper local trên Wayland không tray). Windows không đổi.

**Đã kiểm headless (WSL2, cùng môi trường Phase 5; binary debug + release)**

- `cargo test`: 61/61 (Linux) và 43/43 (Windows); build debug/release 0 warning; `.deb` build lại (zig) + `debcheck.sh` 28/28.
- `swaytest2.sh` (sway headless 2 output + virtual keyboard giữ chỗ `vkhold.py`): đối chứng hai cửa sổ thường → Alt+Tab binding của sway chạy, focus đổi; popup → 2 helper (mỗi output một cái, helper thẻ ở primary được focus), inhibitor `requested` rồi `active on 1 of 1 seat(s)`; Alt+Tab không chạy binding, focus không đổi; Esc đóng cả hai helper (helpers 2 → 0). Trước khi có `vkhold.py`, headless sway không có keyboard thật nên test gửi phím bằng `wtype` tạo virtual keyboard tạm thời và Esc bị mất — đó là hạn chế của harness, không phải lỗi app (đã kiểm lại cả `svcpop.sh` với keyboard giữ chỗ: inhibitor active, binding 0, Esc đóng).
- `svctest.sh` (sway headless + tray host giả): `--autostart` + `startMinimized` → launcher rc=0, svc=1 ui=0, sway tree 0 toplevel, tray item đăng ký; menu “Mở Reminder” → svc=1 ui=1 wins=1; “Thoát” → svc=0 ui=0 wins=0; reminder hẹn giờ khi không có cửa sổ → service spawn 1 helper fullscreen focused, inhibitor active, Esc đóng helper, “Thoát” dọn sạch.
- `wltray.sh` (weston 14 + openbox/Xvfb + watcher SNI giả): “Chạy dưới khay hệ thống” → pixel nội dung mất, svc=1 ui=0 (chỉ còn service), tray item còn; tray Activate mở UI mới (svc=1 ui=1, nội dung hiện lại); menu “Mở Reminder” dùng lại cửa sổ đang mở (không spawn thêm); “Thoát” → svc=0 ui=0. `--autostart` + `startMinimized` → không có pixel cửa sổ ở mọi mốc 800–6000 ms, svc=1 ui=0; “Thoát” thoát sạch.
- Regression: `x11reg.sh`, `x11busy.sh` (98,5 % lúc +0,05 s → 94,6 % lúc +3,10 s, không đứng hình), `x11min.sh`, `wl6.sh` (thanh đổi 362 pixel mẫu/1,5 s; Esc/✕/timeout, helper thoát sạch), `wlmon.sh` (job `monitor: 0/1` đúng màn, dim + thẻ; weston không có protocol → log fallback), `wlmulti.sh` (2 output: helper `card=false` ở màn 1, `card=true` ở màn 0; mẫu thanh mượt ~0,8–0,9 px/130 ms; click trên màn dim và click vị trí ✕ trên màn dim không đóng; Esc trên màn dim đóng cả hai) đều đạt. `cargo build` Windows/Linux 0 warning; `cargo test` 61/61 Linux, 43/43 Windows (bản Windows có 3 cảnh báo dead_code/unused trên code chỉ dùng Linux lúc đầu, đã thêm `cfg_attr`/`let _` và build lại sạch); gỡ 2 dòng debug tạm trong `popup_host.rs`.
- CPU (`cpu1.sh openbox release`, `cpuwl.sh release`, llvmpipe trong WSL): cửa sổ chính rảnh 0 %; popup chiếm ~404 % (X11) / ~414–433 % (helper Wayland) của một nhân vì vẽ lại toàn màn 1920×1200 ở 30 fps bằng render phần mềm — cao hơn bản 250 ms trước (~73 %), đánh đổi để thanh progress mượt; trên máy có GPU chưa đo. Helper dim màn phụ chỉ vẽ lúc intro rồi ngủ tới hết giờ.

**Chưa kiểm chứng (vẫn cần desktop Linux thật)**: GNOME/Mutter thật — hộp thoại “Allow inhibiting shortcuts”, PermissionStore nhớ theo `.desktop`, Alt+Tab/Super thật bị chặn, focus-stealing prevention khi mở helper, click trên màn phụ thật, dò primary qua D-Bus Mutter, dock mất icon/dấu chấm thật, tray GNOME cần extension AppIndicator; KWin/Sway/Hyprland thật; HiDPI/DPI hỗn hợp; tray host thật trên mọi desktop; popup Windows trên desktop thật (nhánh Windows giữ nguyên, chỉ build + unit test).

## Sửa lỗi báo từ Ubuntu — đợt 3 (popup thành ô đen nhỏ, máy treo)

Báo lỗi: bấm “Xem trước” hoặc reminder bắn ra thì chỉ có một ô đen nhỏ, máy treo luôn. Log chẩn đoán từ máy người dùng (máy ảo, một màn `Virtual-1` 2560×1440, Wayland): helper tạo cửa sổ **800×600 pt** (không fullscreen), focus được cho, inhibitor xin nhưng `active on 0 of 1`.

1. **Log chẩn đoán (`src/diag.rs`).** Service và helper do tiến trình khác sinh ra (autostart, service) nên stderr thường mất; các dòng `Reminder: …` về popup/monitor/service giờ ghi thêm vào `~/.config/Reminder/diagnostic.log` (macro `dlog!`, giới hạn 256 KB rồi ghi lại từ đầu). Helper ghi thêm kích thước cửa sổ, tỉ lệ, trạng thái focus.
2. **Fullscreen lúc tạo bị Mutter bỏ qua.** Cửa sổ helper được tạo với fullscreen sẵn (cách egui-winit nhắm đúng output); Mutter bỏ qua yêu cầu đặt trước khi toplevel được map và giữ kích thước mặc định (wlroots thì áp dụng). Sửa: mỗi frame, sau khi cửa sổ đã hiện ≥400 ms, nếu `content_rect` không phủ ≥98 % `monitor_size` thì gửi `ViewportCommand::SetMonitor(index)` (fullscreen borderless trên output của job), lặp mỗi 500 ms tối đa 6 lần; log “fullscreen asked for again” và “window now covers the monitor”. Kiểm trên sway headless: helper thẻ ở frame đầu 800×600, sau lệnh lặp thì phủ 1280×720; Alt+Tab/Esc vẫn như trước.
3. **Treo máy trên máy không có GPU.** Với render phần mềm, vẽ lại toàn màn 30 fps làm cả máy chậm/như treo. Helper đo thời gian vẽ+trình chiếu thực của frame trước (khoảng cách giữa hai frame trừ thời gian chờ đã xin); trên `SLOW_FRAME_MS` = 60 ms thì frame kế đến sau `2 ×` thời gian frame (120–400 ms), tức renderer chậm vẫn dưới ~50 % năng lực. Máy đủ nhanh giữ 30 fps.

**Đã kiểm headless (WSL2)**: `cargo test` 61/61 Linux, 43/43 Windows, build 0 warning; `swaytest2.sh`, `svcpop.sh`, `svcprev.sh` (preview qua socket của service: helper hiện, focus, inhibitor active, Esc đóng), `debcheck.sh` 28/28 với gói mới.

**Chưa kiểm chứng**: máy ảo/GNOME thật của người dùng — ô đen có còn không sau khi fullscreen được áp dụng, máy còn treo không (nếu vẫn treo khi inhibitor đang chờ GNOME chấp nhận, nghi hộp thoại xin phép “Allow inhibiting shortcuts” đang mở), hiệu ứng nhịp vẽ thích ứng trên máy thật.

**Đợt 3b** (báo lại: vẫn ô đen nhỏ, không full màn, Esc không đóng; chưa có log mới):

4. **Xác nhận từ mã nguồn Mutter/GNOME Shell** (đọc `meta-wayland-xdg-shell.c`, `meta-wayland-inhibit-shortcuts*.c`, `inhibitShortcutsDialog.js` trên `main`): `xdg_toplevel.set_fullscreen` trước khi toplevel được map bị bỏ qua (`window == NULL`); sau khi map, `meta_window_make_fullscreen` áp dụng mọi lúc và ràng buộc min/max bị bỏ qua với cửa sổ Wayland đang fullscreen. Inhibitor trên GNOME mở hộp thoại **“Allow inhibiting shortcuts”** (ModalDialog → grab bàn phím/chuột của cả phiên) cho tới khi người dùng trả lời; nút **Deny gắn phím Esc** (nên Esc đầu tiên chỉ trả lời hộp thoại, không đóng popup), Allow/Deny được nhớ theo app có file `.desktop`; Answer lưu vào PermissionStore. Khả năng cao “treo máy” và “Esc không đóng” là do hộp thoại này.
5. Thay đổi: (a) cửa sổ helper Wayland **không cố định kích thước** nữa (`with_resizable(true)`; trước winit gửi min=max=800×600); (b) **chỉ xin inhibitor khi cửa sổ đã phủ ≥98 % monitor** — nếu compositor không cho fullscreen thì không mở hộp thoại chặn cả phiên; (c) log thêm: `window now WxH pt` mỗi lần kích thước đổi, `[build …]` ở dòng khởi động service/helper (để biết tiến trình đang chạy bản mới), cảnh báo sau 8 s nếu inhibitor không được chấp nhận (nói về hộp thoại GNOME), cảnh báo khi hết 6 lần thử mà cửa sổ vẫn không phủ màn; (d) `service::executable()` bỏ hậu tố `“ (deleted)”` của `/proc/self/exe` sau khi nâng cấp gói — trước đây service cũ còn chạy không spawn được helper sau `dpkg -i`.
6. Đã kiểm headless: `cargo test` 62/62 Linux, 43/43 Windows, build 0 warning; `swaytest2.sh` (Alt+Tab bị chặn, focus không đổi, Esc đóng cả hai helper), `svcpop.sh`, `debcheck.sh` 28/28.

**Đợt 4** (log bản `733f7d4`: helper đã fullscreen 2560×1440, inhibitor active 1/1 — lỗi full màn đã hết; user yêu cầu nền chỉ mờ nhẹ, bỏ hiệu ứng phóng to thẻ):

1. Nền quá tối: helper Wayland dùng `clear_color()` màu nền đặc của app phía dưới lớp mờ → không thấy cửa sổ bên dưới. Sửa: `PopupWorker::clear_color` trả về trong suốt (`[0.0; 4]`, cửa sổ đã `with_transparent`), chỉ còn lớp mờ 32 % đen vẽ bằng egui.
2. Bỏ animation scale/slide của thẻ (`ease_out_back_card`, `TSTransform`): thẻ hiện đúng kích thước/vị trí ngay từ khung đầu, chỉ giữ fade-in 180 ms của lớp nền.
3. Headless: `wl6.sh` (weston X11 backend không vẽ gì dưới cửa sổ fullscreen nên pixel nền = đen thay vì màu nền cũ; đã chỉnh probe), `swaytest2.sh`, `svcpop.sh` đạt; `debcheck.sh` 28/28 (đã chỉnh probe màu tương tự). Chưa kiểm trên GNOME thật.

**Đợt 5** (user: vẫn nền đen, muốn trong suốt 60 %):

1. **Nguyên nhân gốc:** giao thức xdg-shell bắt compositor vẽ nền đen dưới cửa sổ fullscreen không đục ("If the fullscreened surface is not opaque, the compositor must make sure that other screen content … are not visible below"), Mutter áp dụng (mutter!2338), weston/sway/niri cũng vậy. Cửa sổ helper fullscreen nên không bao thấy được thứ bên dưới, bất kể alpha của buffer đúng (đã đọc thẳng bộ nhớ chia sẻ: alpha 153/255, ARGB8888; weston-smoke thì blend bình thường). Không có cách nào khắc phục với cửa sổ fullscreen.
2. Sửa: `popup::see_through_wayland()` (GNOME qua `XDG_CURRENT_DESKTOP`/`XDG_SESSION_DESKTOP`) → helper **không fullscreen**: không `with_monitor` (egui-winit tạo cửa sổ fullscreen khi có monitor), `with_fullscreen(false)`, rồi `enforce_fullscreen` gửi `ViewportCommand::InnerSize(monitor)` cho tới khi phủ ≥ 94 % monitor. Mức làm mờ 0.60 (cửa sổ bên dưới thấy 40 %). Bỏ animation scale thẻ (đợt 4).
3. Giới hạn trên GNOME (chưa kiểm trên máy thật): thanh trên cùng của GNOME nằm trên popup (cửa sổ không fullscreen không che được nó); không đặt được cửa sổ helper lên màn chỉ định (Wayland không cho client di chuyển cửa sổ) nên màn phụ có thể không được làm mờ/chặn; các compositor khác giữ fullscreen (nền đen theo giao thức).
4. Headless: weston GL renderer + `XDG_CURRENT_DESKTOP=…GNOME`: pixel nền sau popup = 0.4 × trước (72757c → 2e2f32). `cargo test` 62/62, `wl6.sh`, `swaytest2.sh`, `svcpop.sh` đạt.
5. Sửa lỗi user báo trên Ubuntu Wayland: popup hiện cỡ nhỏ (800×600) rồi mới phóng to (build `2027-01-01.6`). winit không ẩn được cửa sổ trên Wayland, nên cửa sổ helper trên GNOME giờ được tạo ở trạng thái maximized (`with_maximized(true)`): compositor gửi kích thước trước khung hình đầu. Chỉ khi vẫn phủ dưới 94 % monitor thì bỏ maximize và xin kích thước monitor. `see_through_wayland` chỉ đúng trên Wayland (trước đó đúng cả với GNOME chạy X11). Headless weston: khung hình đầu 1918×1143, không còn bước 800×600.
6. Log user (GNOME thật, bản `.6`): maximized chỉ được 2558×1143 trên monitor 2558×1246 (thanh trên + dock ở dưới), app bỏ maximize → cửa sổ về size gốc 800×600 rồi mới phóng to. Sửa (build `2027-01-01.8`): kích thước gốc của cửa sổ = lớn nhất eframe cho phép (xin 16384, eframe cắt về monitor lớn nhất), nên bỏ maximize không làm cửa sổ nhỏ đi. Vị trí dock không được mã cứng: so kích thước cửa sổ vừa nhận với monitor, thiếu ≥ 6 % thì bỏ maximize và xin kích thước monitor. Headless weston (ép ngưỡng 0.99): 1918×1143 → 1918×1175 trực tiếp. Mức làm mờ đổi thành 75 % đục (user thấy 60 % trong quá).
7. User (bản `.8`, GNOME thật): popup hiện trong vùng maximized (chưa tới dock ở dưới) rồi mới nhảy ra toàn màn hình — bỏ maximize luôn là một bước nhảy nhìn thấy được. Sửa (build `2027-01-01.9`): cửa sổ helper không maximize nữa; tạo với kích thước gốc 16384×16384 (eframe cắt về monitor lớn nhất) nên khung hình đầu đã bằng monitor; ngưỡng phủ 0.98. Giới hạn còn lại: với tỉ lệ thu pha không nguyên (125 %, 150 %), kích thước gốc bị tính theo tỉ lệ `wl_output` làm tròn nên cửa sổ có thể nhỏ hơn monitor ở khung hình đầu và bị xin lại kích thước một lần; không tái hiện được trong headless. Headless weston: khung hình đầu 1918×1175, không có lần xin kích thước nào.
8. User (bản `.9`, GNOME thật, 2 màn hình): vẫn tương tác được với app trên màn hình phụ. Nguyên nhân: helper của màn hình phụ là cửa sổ thường (Wayland không cho đặt lên output chỉ định) và chuột chỉ bị khoá trên X11. Sửa (build `2027-01-02.1`): (a) helper chỉ làm mờ (`card: false`) là cửa sổ fullscreen trên output của nó (`with_monitor`, như trên các desktop khác); đánh đổi: compositor lót nền đen dưới cửa sổ fullscreen nên màn hình phụ nền đen thay vì trong suốt; (b) helper của thẻ (màn hình chính) xin `CursorGrab::Confined` — chuột không rời cửa sổ thẻ khi popup mở. Headless weston GL 2 output + tên GNOME: 2 helper, click trên output phụ bị chặn, Esc đóng. Chưa kiểm trên GNOME thật.
9. User muốn màn hình phụ cũng trong suốt như màn hình chính. Cách làm (build `2027-01-02.2`): trên GNOME, thay vì một helper cho mỗi output, chỉ một helper có cửa sổ bằng hình chữ nhật bao hết mọi output (`Span`: vị trí/kích thước các output đọc qua `xdg-output`, có cả tỉ lệ thu pha không nguyên; fallback `wl_output` geometry/mode/scale), không cắt về kích thước monitor lớn nhất; thẻ vẽ ở tâm output chính. Cửa sổ vẫn không fullscreen nên vẫn trong suốt; chuột bị khoá trong cửa sổ này (trải mọi màn hình). Rủi ro: compositor có thể chỉ vẽ cửa sổ trong phạm vi một output — weston headless thì đúng như vậy (ảnh chụp: output thứ hai không được làm mờ dù cửa sổ 1600×600), GNOME chưa kiểm được; nếu GNOME cũng vậy thì màn hình phụ không chặn được và phải quay về bước 8. Headless: bố cục 2 output đọc đúng (0,0,800,600) và (800,0,800,600), 1 helper, cửa sổ 1600×600.
10. User thử bản `.2` (màn phụ dọc, màn chính ngang): thẻ không nằm giữa màn chính, màn phụ không được làm mờ. Nguyên nhân: client không biết compositor đặt cửa sổ thường ở đâu; toạ độ thẻ và vùng phủ được tính như thể góc trên trái cửa sổ trùng với góc của hình chữ nhật bao, điều đó không đúng trên GNOME khi màn phụ nằm bên trái hoặc phía trên màn chính. Không có giao thức nào cho biết hoặc đặt vị trí cửa sổ thường trên Wayland. Quyết định (build `2027-01-02.3`): quay về cách bước 8 (màn chính trong suốt, màn phụ fullscreen nền đen) làm mặc định; cách một cửa sổ trải mọi output chỉ bật khi đặt biến `REMINDER_SPAN_WINDOW`. Chưa có cách nào vừa trong suốt vừa chặn được trên màn phụ với GNOME.
11. User thấy nền trên màn phụ xuất hiện chậm hơn màn chính một chút (build `2027-01-02.4`). Làm: khi có từ hai helper, mỗi helper ở khung hình đầu ghi file `<job>.ready` rồi chờ (ngủ 2 ms mỗi lần, tối đa 1500 ms từ khi tiến trình khởi động) file `<job>.go` trước khi vẽ; cửa sổ chỉ hiện khi có khung hình đầu nên chưa có gì hiện ra trong lúc chờ. Tiến trình chính (thread `popup-release`) thấy mọi `.ready` (hoặc hết 700 ms) thì ghi `.go` cho các helper làm mờ trước, helper thẻ sau 20 ms (compositor focus cửa sổ hiện cuối cùng). Sau khi nhận lệnh hiển thị, `start_at_ms` của helper được đặt lại để hiệu ứng và đếm giờ bắt đầu từ lúc hiện. Chỉ áp dụng khi có từ 2 helper; biến `REMINDER_NO_SYNC` tắt để so sánh. Đo headless (weston 2 output, pixel mỗi output): không đồng bộ lệch 11 ms, có đồng bộ lệch 34 ms (20 ms là chủ ý, phần còn lại do cách đo ~15–30 ms) — môi trường headless không tái hiện được độ trễ của GNOME; hiệu quả thật chưa kiểm chứng. File `.ready`/`.go` được dọn khi helper thoát và khi tiến trình chính dừng helper.
12. Bản `.4`: user thấy nền đen màn phụ nhanh hơn thẻ; bản `.5` (bỏ fade-in khi được release) vẫn vậy → GNOME hiện cửa sổ thường (thẻ) trễ hơn cửa sổ fullscreen. Bản `2027-01-02.6`: đổi thứ tự: thẻ được release trước khi mọi helper sẵn sàng; helper thẻ xin `wl_callback` trên surface của mình (`wayland_shortcuts::FrameWatch`, cùng cách bind như inhibitor: `Connection::from_backend`, chỉ `dispatch_pending`) và ghi `<job>.shown` khi nhận `done` (compositor đã hiện khung hình đầu); tiến trình chính thấy `.shown` (hoặc hết `SHOWN_TIMEOUT` 300 ms) mới ghi `.go` cho helper làm mờ. Nhờ đó thứ tự không phụ thuộc độ trễ của GNOME với cửa sổ thẻ. Không Wayland (X11) → helper ghi `.shown` ngay ở khung hình đầu. Headless weston 2 output: output thẻ đổi trước output phụ 20 ms, các màn khác được release sau thẻ 29 ms; 62/62 test; chưa kiểm GNOME thật, chưa chạy test Windows cho bản này.

---

**Rủi ro chính**

- ~~Keyboard/pointer grab trên X11 có thể khác nhau giữa GNOME Xorg, KDE X11, Xfce~~ → đã kiểm với openbox/metacity/xfwm4 (Hướng A, grab keyboard active + `CursorGrab` của winit) và openbox/metacity với Hướng B; WM thật của GNOME/KDE/Xfce vẫn cần kiểm ở Phase 5.
- ~~Override-redirect có thể xung đột với winit/egui~~ → đã dùng (Hướng B) sau khi WM quản lý gây nháy/lệch trên Ubuntu; kiểm headless với winit/egui không thấy xung đột (map sau frame đầu, focus trả về cửa sổ chính nhờ WM fallback).
- Transparency trên X11 cần compositor; không có compositor thì nền mờ thành nền đen đặc (đã thấy trên Xvfb không compositor).
- Wayland không thể đạt 100% hành vi khóa như Windows trên mọi compositor.
- Tray Linux phụ thuộc StatusNotifierItem host/desktop environment.
- Không có môi trường Xorg thật thì không thể xác nhận pass hoàn toàn.

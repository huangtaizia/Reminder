# Reminder

Ứng dụng nhắc nhở cho desktop, viết bằng Rust thuần với giao diện egui/eframe. Chạy trên Windows và Linux (X11, Wayland).

Toàn bộ mã nguồn nằm trong [`rust/`](rust/). Xem [`rust/README.md`](rust/README.md) để biết cách build, chạy và các phím tắt; [`rust/PLAN_LINUX.md`](rust/PLAN_LINUX.md) ghi lại bản port Linux.

## Build

```sh
cd rust
cargo run --release
```

Bản Linux đóng gói `.deb`: `rust/packaging/linux/build-deb.sh`.

## Bản phát hành

`scripts/build-release.ps1` (chạy trên Windows) build cả bản Windows lẫn bản Linux vào thư mục `release/` ở gốc repo, kèm `SHA256SUMS.txt`. Bản `.deb` được build qua WSL.

## Giấy phép

Apache-2.0, xem [`LICENSE`](LICENSE).

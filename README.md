# VieNeu Studio — Local Vietnamese Voice Engine

> **Tác giả:** **Khoi Nguyen**  
> Ứng dụng Desktop Native viết bằng **Rust (`eframe`/`egui`)** tích hợp **VieNeu-TTS Local (0đ)** + **FFmpeg Studio FX**, giúp tạo giọng đọc tiếng Việt tự nhiên, nhân bản giọng KOC (Voice Cloning), trộn nhạc nền Auto-Ducking, xuất phụ đề `.srt` chuẩn CapCut và đọc hàng loạt từ file Excel — chạy hoàn toàn trên máy cá nhân, **không tốn phí API hàng tháng**.

---

## Tải bộ cài đặt (Installers)

| Hệ điều hành | Kiến trúc | File cài đặt | Dung lượng |
| :--- | :---: | :--- | :---: |
| **macOS** | Apple Silicon (M1/M2/M3/M4) | [**Tải VieNeu-Studio-macOS-arm64.dmg**](https://github.com/nguyentienkhoidev/VieNeu-Studio/raw/main/dist/VieNeu-Studio-macOS-arm64.dmg) | ~3.7 MB |
| **Windows** | Windows 10/11 (x64 Portable) | [**Tải VieNeu-Studio-Windows-x64.zip**](https://github.com/nguyentienkhoidev/VieNeu-Studio/raw/main/dist/VieNeu-Studio-Windows-x64.zip) | ~5.5 MB |

*(Hoặc mở trực tiếp trong thư mục [`dist/`](./dist/) của repository này.)*

---

## Tính năng nổi bật

- **25+ Giọng đọc tiếng Việt có sẵn (Bắc / Trung / Nam):** Lọc nhanh theo giới tính, vùng miền, tìm kiếm theo tên và **nghe thử từng giọng (cache 0s)** ngay trên thanh bên.
- **Thư viện Giọng Clone cá nhân (Zero-Shot Voice Cloning):** Chỉ cần 1 đoạn ghi âm mẫu **3–10 giây** (hỗ trợ trực tiếp `.m4a`, `.mp3`, `.wav`, `.aac`, `.mp4`), lưu thành thẻ giọng riêng để tái sử dụng bằng 1 click.
- **Tạo bản nháp trước — Ưng ý mới lưu:** Không ghi rác ổ đĩa; nghe thử với sóng âm động (waveform), khi ưng ý mới bấm **Lưu MP3 (192k)** hoặc **Lưu WAV** vào bất kỳ thư mục nào. Tự động nạp lại lịch sử các bản đã lưu khi mở lại app và hỗ trợ xóa sạch.
- **Bộ xử lý âm thanh Studio (FFmpeg):**
  - **Tốc độ đọc (`0.85x – 1.35x`)** với thanh kéo trực quan & 5 mốc chọn nhanh (`0.9x` – `1.3x`).
  - **Cắt khoảng lặng thừa (Auto Trim Silence)** cho nhịp đọc TikTok dồn dập, cuốn hút.
  - **Studio Voice EQ:** Làm giọng trong, ấm và dày hơn như thu mic phòng thu.
  - **Nhạc nền (BGM) + Auto-Ducking:** Tự động lặp/cắt nhạc nền vừa khít giọng đọc, tự hạ nhỏ nhạc khi có tiếng nói (`sidechaincompress`) và fade-out mượt cuối bài.
- **Xuất kèm phụ đề `.srt` chuẩn CapCut:** Tự động xuất file `.srt` đi kèm mỗi file âm thanh để kéo thẳng vào CapCut dựng video.
- **Đọc hàng loạt từ Excel (`.xlsx` / `.xls`):** Import trực tiếp bảng kịch bản Excel (Cột A: Tên file, Cột B: Nội dung đọc — hoặc chỉ 1 cột Nội dung), chạy hàng loạt ra hàng chục file MP3/WAV + `.srt` với thanh tiến độ thực.

---

## Hướng dẫn cài đặt & sử dụng

### 1. Trên macOS (Apple Silicon)
1. Tải và mở file [`VieNeu-Studio-macOS-arm64.dmg`](./dist/VieNeu-Studio-macOS-arm64.dmg).
2. Kéo **`VieNeu Studio.app`** vào thư mục **`Applications`**.
3. **Lần đầu tiên trên máy mới:** Chạy **`Install-Runtime-Mac.command`** (kèm sẵn trong `.dmg`, yêu cầu có Python 3.12 & `ffmpeg` — cài nhanh qua `brew install python@3.12 ffmpeg`) để thiết lập môi trường `VieNeu-TTS` cục bộ.
4. Mở **`VieNeu Studio.app`** và sử dụng *(lần đầu macOS báo ứng dụng chưa ký thì chuột phải -> Open)*.

### 2. Trên Windows 10/11 (x64)
1. Tải và giải nén [`VieNeu-Studio-Windows-x64.zip`](./dist/VieNeu-Studio-Windows-x64.zip).
2. **Lần đầu tiên:** Double-click **`Install-Runtime-Windows.bat`** (yêu cầu máy đã cài Python 3.12) để tự động khởi tạo `.venv` và cài `vieneu`.
   - *Lưu ý:* Để dùng tính năng **Nhạc nền (BGM)**, **Studio EQ** và **Lưu MP3**, hãy cài `ffmpeg` vào `PATH` (ví dụ `winget install Gyan.FFmpeg`) hoặc đặt file `ffmpeg.exe` vào thư mục `bin\` cạnh `VieNeu Studio.exe`.
3. Mở **`VieNeu Studio.exe`** *(nếu Windows SmartScreen hiện cảnh báo lần đầu, bấm **More info -> Run anyway**)*.

---

## Cấu trúc mã nguồn & Tự build từ Source

```text
.
├── Cargo.toml                 # Dependencies Rust (eframe/egui, reqwest, rfd, calamine)
├── src/main.rs                # Giao diện Enterprise Dark UI & Cross-Platform controller
├── tts_worker/server.py       # Local HTTP Worker (VieNeu-TTS ONNX + FFmpeg FX + SRT)
├── scripts/
│   ├── package_macos.sh       # Script build & đóng gói .app + .dmg cho macOS
│   └── build_windows.ps1      # Script build & đóng gói .exe + .zip cho Windows
├── dist/
│   ├── VieNeu-Studio-macOS-arm64.dmg
│   └── VieNeu-Studio-Windows-x64.zip
└── .github/workflows/release.yml  # CI tự động build macOS & Windows
```

### Build local cho Developer
```bash
# 1. Cài Python 3.12 venv + VieNeu-TTS
python3.12 -m venv .venv
.venv/bin/pip install --upgrade pip vieneu

# 2. Chạy app bằng Rust
cargo run --release
```

---

## Bản quyền & Tác giả
Phát triển bởi **Khoi Nguyen** ([@nguyentienkhoidev](https://github.com/nguyentienkhoidev)).

#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

use calamine::{open_workbook_auto, Data, Reader};
use eframe::egui;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;
#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x08000000;

const WORKER_URL: &str = "http://127.0.0.1:18765";

// Enterprise Dark Palette (Linear / macOS Pro inspired)
const BG_APP: egui::Color32 = egui::Color32::from_rgb(9, 13, 22);
const BG_SIDEBAR: egui::Color32 = egui::Color32::from_rgb(13, 18, 30);
const BG_CARD: egui::Color32 = egui::Color32::from_rgb(18, 25, 39);
const BG_INPUT: egui::Color32 = egui::Color32::from_rgb(11, 16, 26);
const BG_TRACK: egui::Color32 = egui::Color32::from_rgb(40, 52, 76);
const BORDER_SUBTLE: egui::Color32 = egui::Color32::from_rgb(38, 50, 74);
const TEXT_PRIMARY: egui::Color32 = egui::Color32::from_rgb(241, 245, 249);
const TEXT_MUTED: egui::Color32 = egui::Color32::from_rgb(148, 163, 184);
const ACCENT: egui::Color32 = egui::Color32::from_rgb(99, 102, 241);
const ACCENT_SOFT: egui::Color32 = egui::Color32::from_rgb(30, 38, 72);
const ACCENT_TEXT: egui::Color32 = egui::Color32::from_rgb(165, 180, 252);
const EMERALD: egui::Color32 = egui::Color32::from_rgb(16, 185, 129);
const AMBER: egui::Color32 = egui::Color32::from_rgb(245, 158, 11);
const ROSE: egui::Color32 = egui::Color32::from_rgb(244, 63, 94);

#[derive(Debug, Clone, Deserialize)]
struct PresetVoice {
    id: String,
    desc: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SavedClone {
    id: String,
    name: String,
    audio_path: String,
}

#[derive(Debug, Deserialize)]
struct HealthResponse {
    ok: bool,
    #[serde(default)]
    voices: Vec<PresetVoice>,
}

#[derive(Debug, Serialize)]
struct SynthesizeRequest {
    text: String,
    voice_id: String,
    ref_audio: String,
    bgm_path: String,
    bgm_volume: f32,
    speed: f32,
    trim_silence: bool,
    studio_eq: bool,
    auto_duck: bool,
    output_path: String,
    srt_output_path: String,
}

#[derive(Debug, Deserialize)]
struct SynthesizeResponse {
    ok: bool,
    output_path: Option<String>,
    srt_path: Option<String>,
    duration_sec: Option<f64>,
    elapsed_sec: Option<f64>,
    error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct GeneratedItem {
    id: String,
    temp_path: String,
    #[serde(default)]
    temp_srt_path: Option<String>,
    saved_path: Option<String>,
    #[serde(default)]
    saved_srt_path: Option<String>,
    file_name: String,
    voice_label: String,
    #[serde(default)]
    duration_sec: f64,
    elapsed_sec: f64,
    preview_text: String,
}

enum WorkerEvent {
    Ready(Vec<PresetVoice>),
    StartupError(String),
    SynthDone(Result<GeneratedItem, String>),
    VoicePreviewDone(Result<(String, String), String>),
    BatchProgress {
        done: usize,
        total: usize,
        last_name: String,
        err: Option<String>,
    },
    BatchFinished {
        ok_count: usize,
        fail_count: usize,
        out_dir: String,
    },
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum VoiceMode {
    Preset,
    Clone,
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum WorkspaceTab {
    Single,
    Batch,
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum BatchFormat {
    Mp3,
    Wav,
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum RegionFilter {
    All,
    Female,
    Male,
    North,
    South,
    Central,
}

impl RegionFilter {
    fn label(&self) -> &'static str {
        match self {
            Self::All => "Tất cả",
            Self::Female => "Nữ",
            Self::Male => "Nam",
            Self::North => "Bắc",
            Self::South => "Nam bộ",
            Self::Central => "Trung",
        }
    }

    fn matches(&self, desc: &str) -> bool {
        let lower = desc.to_lowercase();
        match self {
            Self::All => true,
            Self::Female => lower.contains("nữ"),
            Self::Male => lower.contains("— nam") || lower.contains("nam ·"),
            Self::North => lower.contains("· bắc"),
            Self::South => lower.contains("· nam"),
            Self::Central => lower.contains("· trung"),
        }
    }
}

struct PilotApp {
    status: String,
    is_error: bool,
    is_ready: bool,
    is_generating: bool,
    previewing_voice_id: Option<String>,

    // Voice studio state
    voices: Vec<PresetVoice>,
    selected_voice_idx: usize,
    voice_search: String,
    region_filter: RegionFilter,
    voice_mode: VoiceMode,

    // Saved Clone library
    saved_clones: Vec<SavedClone>,
    selected_clone_id: Option<String>,
    new_clone_name: String,
    new_clone_path: String,

    // Studio Audio FX & BGM & SRT
    speed: f32,
    trim_silence: bool,
    studio_eq: bool,
    export_srt: bool,
    bgm_enabled: bool,
    bgm_path: String,
    bgm_volume: f32,
    auto_duck: bool,

    // Workspace tabs
    workspace_tab: WorkspaceTab,
    text: String,

    // Batch TTS state
    batch_text: String,
    batch_out_dir: String,
    batch_format: BatchFormat,
    batch_running: bool,
    batch_done: usize,
    batch_total: usize,
    batch_log: Vec<String>,

    // Audio playback & history
    active_audio: Option<GeneratedItem>,
    playing_id: Option<String>,
    history: Vec<GeneratedItem>,
    worker_child: Option<Child>,
    player_child: Option<Child>,
    tx: Sender<WorkerEvent>,
    rx: Receiver<WorkerEvent>,
    project_dir: PathBuf,
    app_data_dir: PathBuf,
}

impl PilotApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        configure_studio_theme(&cc.egui_ctx);
        load_vietnamese_font(&cc.egui_ctx);

        let project_dir = resolve_project_dir();
        let app_data_dir = resolve_app_data_dir();
        let _ = std::fs::create_dir_all(&app_data_dir);

        let saved_history = load_saved_history(&app_data_dir);
        let initial_active = saved_history.first().cloned();
        let saved_clones = load_saved_clones(&app_data_dir);
        let selected_clone_id = saved_clones.first().map(|c| c.id.clone());
        let default_batch_dir = resolve_default_outputs_dir(&project_dir)
            .to_string_lossy()
            .to_string();

        let (tx, rx) = mpsc::channel();
        let worker_child = spawn_python_worker(&project_dir, &tx);

        let poll_tx = tx.clone();
        thread::spawn(move || {
            let client = reqwest::blocking::Client::builder()
                .timeout(Duration::from_secs(3))
                .build()
                .expect("http client");

            for _ in 0..180 {
                if let Ok(resp) = client.get(format!("{WORKER_URL}/health")).send() {
                    if let Ok(parsed) = resp.json::<HealthResponse>() {
                        if parsed.ok {
                            let _ = poll_tx.send(WorkerEvent::Ready(parsed.voices));
                            return;
                        }
                    }
                }
                thread::sleep(Duration::from_secs(1));
            }
            let _ = poll_tx.send(WorkerEvent::StartupError(
                "Hết thời gian chờ khởi động VieNeu-TTS worker.".into(),
            ));
        });

        Self {
            status: "Đang khởi động engine VieNeu-TTS Local...".into(),
            is_error: false,
            is_ready: false,
            is_generating: false,
            previewing_voice_id: None,
            voices: Vec::new(),
            selected_voice_idx: 0,
            voice_search: String::new(),
            region_filter: RegionFilter::All,
            voice_mode: VoiceMode::Preset,
            saved_clones,
            selected_clone_id,
            new_clone_name: String::new(),
            new_clone_path: String::new(),
            speed: 1.05,
            trim_silence: true,
            studio_eq: true,
            export_srt: true,
            bgm_enabled: false,
            bgm_path: String::new(),
            bgm_volume: 0.15,
            auto_duck: true,
            workspace_tab: WorkspaceTab::Single,
            text: "Trời ơi mấy bà ơi, từ ngày mua cái máy hút bụi mini này về mình nhàn hẳn luôn. Lực hút siêu mạnh, hút sạch tóc rụng trên giường, giá đang giảm cực sâu bấm giỏ hàng góc trái nha!".into(),
            batch_text: "sp_01 | Mấy bà ơi máy hút bụi mini này hút siêu sạch tóc rụng trên giường, bấm giỏ hàng góc trái ngay nha!\nsp_02 | Sữa rửa mặt dịu nhẹ cho da dầu mụn, rửa xong da mềm mịn không hề khô căng luôn ạ!".into(),
            batch_out_dir: default_batch_dir,
            batch_format: BatchFormat::Mp3,
            batch_running: false,
            batch_done: 0,
            batch_total: 0,
            batch_log: Vec::new(),
            active_audio: initial_active,
            playing_id: None,
            history: saved_history,
            worker_child,
            player_child: None,
            tx,
            rx,
            project_dir,
            app_data_dir,
        }
    }

    fn resolve_active_voice(&self) -> Result<(String, String, String), String> {
        match self.voice_mode {
            VoiceMode::Preset => {
                let vid = self
                    .voices
                    .get(self.selected_voice_idx)
                    .map(|v| v.id.clone())
                    .unwrap_or_default();
                let label = if vid.is_empty() {
                    "Mặc định".into()
                } else {
                    vid.clone()
                };
                Ok((vid, String::new(), label))
            }
            VoiceMode::Clone => {
                if let Some(sel_id) = self.selected_clone_id.as_deref() {
                    if let Some(c) = self.saved_clones.iter().find(|x| x.id == sel_id) {
                        return Ok((
                            String::new(),
                            c.audio_path.clone(),
                            format!("Clone: {}", c.name),
                        ));
                    }
                }
                if !self.new_clone_path.trim().is_empty() {
                    let name = if self.new_clone_name.trim().is_empty() {
                        PathBuf::from(&self.new_clone_path)
                            .file_name()
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_else(|| "Clone".into())
                    } else {
                        self.new_clone_name.trim().to_string()
                    };
                    return Ok((
                        String::new(),
                        self.new_clone_path.trim().to_string(),
                        format!("Clone: {name}"),
                    ));
                }
                Err("Vui lòng chọn hoặc lưu 1 giọng Clone mẫu trước.".into())
            }
        }
    }

    fn current_voice_label(&self) -> String {
        self.resolve_active_voice()
            .map(|(_, _, label)| label)
            .unwrap_or_else(|_| "Chưa chọn giọng".into())
    }

    fn save_new_clone_to_library(&mut self) {
        let src = self.new_clone_path.trim().to_string();
        if src.is_empty() || !PathBuf::from(&src).exists() {
            self.is_error = true;
            self.status = "Vui lòng chọn file âm thanh mẫu hợp lệ trước khi lưu.".into();
            return;
        }
        let name = if self.new_clone_name.trim().is_empty() {
            PathBuf::from(&src)
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| "Giọng Clone".into())
        } else {
            self.new_clone_name.trim().to_string()
        };

        let clones_dir = self.app_data_dir.join("saved_clones");
        let _ = std::fs::create_dir_all(&clones_dir);

        let ts = now_millis();
        let ext = PathBuf::from(&src)
            .extension()
            .map(|e| e.to_string_lossy().to_string())
            .unwrap_or_else(|| "wav".into());
        let id = format!("clone_{ts}");
        let dest = clones_dir.join(format!("{id}.{ext}"));

        match std::fs::copy(&src, &dest) {
            Ok(_) => {
                let item = SavedClone {
                    id: id.clone(),
                    name: name.clone(),
                    audio_path: dest.to_string_lossy().to_string(),
                };
                self.saved_clones.insert(0, item);
                self.selected_clone_id = Some(id);
                self.new_clone_name.clear();
                self.new_clone_path.clear();
                persist_saved_clones(&self.app_data_dir, &self.saved_clones);
                self.is_error = false;
                self.status = format!("Đã lưu giọng Clone \"{name}\" vào thư viện!");
            }
            Err(e) => {
                self.is_error = true;
                self.status = format!("Không sao chép được file giọng mẫu: {e}");
            }
        }
    }

    fn delete_saved_clone(&mut self, clone_id: &str) {
        if let Some(pos) = self.saved_clones.iter().position(|c| c.id == clone_id) {
            let removed = self.saved_clones.remove(pos);
            let _ = std::fs::remove_file(&removed.audio_path);
            if self.selected_clone_id.as_deref() == Some(clone_id) {
                self.selected_clone_id = self.saved_clones.first().map(|c| c.id.clone());
            }
            persist_saved_clones(&self.app_data_dir, &self.saved_clones);
            self.is_error = false;
            self.status = format!("Đã xóa giọng Clone \"{}\"", removed.name);
        }
    }

    fn trigger_voice_preview(&mut self, voice_id: &str, ref_audio: Option<&str>, display_name: &str) {
        if !self.is_ready || self.is_generating || self.batch_running || self.previewing_voice_id.is_some() {
            return;
        }
        let preview_dir = self.app_data_dir.join("voice_previews");
        let _ = std::fs::create_dir_all(&preview_dir);

        let key_raw = ref_audio
            .map(|_| format!("clone_{voice_id}"))
            .unwrap_or_else(|| voice_id.to_string());
        let safe_name: String = key_raw
            .chars()
            .map(|c| if c.is_alphanumeric() { c } else { '_' })
            .collect();
        let wav_path = preview_dir.join(format!("preview_{safe_name}.wav"));

        if wav_path.exists() {
            let p = wav_path.to_string_lossy().to_string();
            self.play_raw_path(
                &format!("voice_preview:{key_raw}"),
                &p,
                &format!("Nghe thử giọng {display_name}"),
            );
            return;
        }

        let vid = if ref_audio.is_some() {
            String::new()
        } else {
            voice_id.to_string()
        };
        let ref_str = ref_audio.unwrap_or("").to_string();
        let out_str = wav_path.to_string_lossy().to_string();
        let tx = self.tx.clone();
        let preview_key = key_raw.clone();
        let dname = display_name.to_string();
        self.previewing_voice_id = Some(preview_key.clone());
        self.is_error = false;
        self.status = format!("Đang tạo mẫu nghe thử cho giọng {dname}...");

        thread::spawn(move || {
            let client = match reqwest::blocking::Client::builder()
                .timeout(Duration::from_secs(120))
                .build()
            {
                Ok(c) => c,
                Err(e) => {
                    let _ = tx.send(WorkerEvent::VoicePreviewDone(Err(e.to_string())));
                    return;
                }
            };

            let req = SynthesizeRequest {
                text: format!(
                    "Xin chào, mình là {dname}, rất vui được đồng hành cùng bạn trong video hôm nay!"
                ),
                voice_id: vid,
                ref_audio: ref_str,
                bgm_path: String::new(),
                bgm_volume: 0.15,
                speed: 1.0,
                trim_silence: false,
                studio_eq: true,
                auto_duck: false,
                output_path: out_str.clone(),
                srt_output_path: String::new(),
            };

            match client
                .post(format!("{WORKER_URL}/synthesize"))
                .json(&req)
                .send()
            {
                Ok(resp) => match resp.json::<SynthesizeResponse>() {
                    Ok(body) if body.ok => {
                        let _ = tx.send(WorkerEvent::VoicePreviewDone(Ok((
                            preview_key,
                            body.output_path.unwrap_or(out_str),
                        ))));
                    }
                    Ok(body) => {
                        let _ = tx.send(WorkerEvent::VoicePreviewDone(Err(
                            body.error.unwrap_or_else(|| "Lỗi tạo nghe thử".into()),
                        )));
                    }
                    Err(e) => {
                        let _ = tx.send(WorkerEvent::VoicePreviewDone(Err(e.to_string())));
                    }
                },
                Err(e) => {
                    let _ = tx.send(WorkerEvent::VoicePreviewDone(Err(e.to_string())));
                }
            }
        });
    }

    fn trigger_synthesize(&mut self) {
        let trimmed = self.text.trim().to_string();
        if trimmed.is_empty() {
            self.is_error = true;
            self.status = "Vui lòng nhập nội dung kịch bản tiếng Việt.".into();
            return;
        }

        let (voice_id, ref_audio, voice_label) = match self.resolve_active_voice() {
            Ok(v) => v,
            Err(msg) => {
                self.is_error = true;
                self.status = msg;
                return;
            }
        };

        let bgm_path = if self.bgm_enabled {
            self.bgm_path.trim().to_string()
        } else {
            String::new()
        };
        if self.bgm_enabled && bgm_path.is_empty() {
            self.is_error = true;
            self.status = "Bạn đã bật nhạc nền nhưng chưa chọn file nhạc.".into();
            return;
        }

        let ts = now_millis();
        let id = format!("take_{ts}");
        let file_name = format!("vieneu_{}.wav", ts / 1000);
        let preview_dir = std::env::temp_dir().join("vieneu_pilot_preview");
        let _ = std::fs::create_dir_all(&preview_dir);
        let out_path = preview_dir.join(&file_name).to_string_lossy().to_string();
        let srt_path = if self.export_srt {
            preview_dir
                .join(format!("vieneu_{}.srt", ts / 1000))
                .to_string_lossy()
                .to_string()
        } else {
            String::new()
        };

        let bgm_volume = self.bgm_volume;
        let speed = self.speed;
        let trim_silence = self.trim_silence;
        let studio_eq = self.studio_eq;
        let auto_duck = self.auto_duck;

        self.is_error = false;
        self.is_generating = true;
        self.status = format!("Đang tổng hợp giọng đọc ({voice_label})...");

        let tx = self.tx.clone();
        let preview: String = trimmed.chars().take(72).collect();

        thread::spawn(move || {
            let client = match reqwest::blocking::Client::builder()
                .timeout(Duration::from_secs(300))
                .build()
            {
                Ok(c) => c,
                Err(e) => {
                    let _ = tx.send(WorkerEvent::SynthDone(Err(e.to_string())));
                    return;
                }
            };

            let req = SynthesizeRequest {
                text: trimmed,
                voice_id,
                ref_audio,
                bgm_path,
                bgm_volume,
                speed,
                trim_silence,
                studio_eq,
                auto_duck,
                output_path: out_path,
                srt_output_path: srt_path,
            };

            match client
                .post(format!("{WORKER_URL}/synthesize"))
                .json(&req)
                .send()
            {
                Ok(resp) => match resp.json::<SynthesizeResponse>() {
                    Ok(body) if body.ok => {
                        let item = GeneratedItem {
                            id,
                            file_name,
                            temp_path: body.output_path.unwrap_or_default(),
                            temp_srt_path: body.srt_path,
                            saved_path: None,
                            saved_srt_path: None,
                            voice_label,
                            duration_sec: body.duration_sec.unwrap_or(0.0),
                            elapsed_sec: body.elapsed_sec.unwrap_or(0.0),
                            preview_text: preview,
                        };
                        let _ = tx.send(WorkerEvent::SynthDone(Ok(item)));
                    }
                    Ok(body) => {
                        let msg = body
                            .error
                            .unwrap_or_else(|| "Lỗi không xác định từ worker".into());
                        let _ = tx.send(WorkerEvent::SynthDone(Err(msg)));
                    }
                    Err(e) => {
                        let _ = tx.send(WorkerEvent::SynthDone(Err(format!(
                            "Lỗi đọc phản hồi: {e}"
                        ))));
                    }
                },
                Err(e) => {
                    let _ = tx.send(WorkerEvent::SynthDone(Err(format!(
                        "Không kết nối được worker: {e}"
                    ))));
                }
            }
        });
    }

    fn trigger_batch(&mut self) {
        let entries = parse_batch_lines(&self.batch_text);
        if entries.is_empty() {
            self.is_error = true;
            self.status = "Danh sách hàng loạt đang trống. Hãy nhập hoặc Import CSV/TXT.".into();
            return;
        }

        let (voice_id, ref_audio, voice_label) = match self.resolve_active_voice() {
            Ok(v) => v,
            Err(msg) => {
                self.is_error = true;
                self.status = msg;
                return;
            }
        };

        let bgm_path = if self.bgm_enabled {
            self.bgm_path.trim().to_string()
        } else {
            String::new()
        };
        if self.bgm_enabled && bgm_path.is_empty() {
            self.is_error = true;
            self.status = "Bạn đã bật nhạc nền nhưng chưa chọn file nhạc.".into();
            return;
        }

        let out_dir = PathBuf::from(self.batch_out_dir.trim());
        if let Err(e) = std::fs::create_dir_all(&out_dir) {
            self.is_error = true;
            self.status = format!("Không tạo được thư mục xuất: {e}");
            return;
        }

        let total = entries.len();
        self.batch_running = true;
        self.batch_done = 0;
        self.batch_total = total;
        self.batch_log.clear();
        self.is_error = false;
        self.status = format!("Đang chạy hàng loạt {total} file ({voice_label})...");

        let tx = self.tx.clone();
        let bgm_volume = self.bgm_volume;
        let speed = self.speed;
        let trim_silence = self.trim_silence;
        let studio_eq = self.studio_eq;
        let auto_duck = self.auto_duck;
        let export_srt = self.export_srt;
        let as_mp3 = self.batch_format == BatchFormat::Mp3;
        let ffmpeg = find_ffmpeg(&self.project_dir);
        let out_dir_str = out_dir.to_string_lossy().to_string();

        thread::spawn(move || {
            let client = match reqwest::blocking::Client::builder()
                .timeout(Duration::from_secs(300))
                .build()
            {
                Ok(c) => c,
                Err(e) => {
                    let _ = tx.send(WorkerEvent::BatchProgress {
                        done: 0,
                        total,
                        last_name: "init".into(),
                        err: Some(e.to_string()),
                    });
                    let _ = tx.send(WorkerEvent::BatchFinished {
                        ok_count: 0,
                        fail_count: total,
                        out_dir: out_dir_str,
                    });
                    return;
                }
            };

            let mut ok_count = 0usize;
            let mut fail_count = 0usize;
            let tmp_dir = std::env::temp_dir().join("vieneu_batch_tmp");
            let _ = std::fs::create_dir_all(&tmp_dir);

            for (i, (stem, text)) in entries.into_iter().enumerate() {
                let wav_target = if as_mp3 {
                    tmp_dir.join(format!("{stem}.wav"))
                } else {
                    out_dir.join(format!("{stem}.wav"))
                };
                let srt_target = if export_srt {
                    out_dir.join(format!("{stem}.srt")).to_string_lossy().to_string()
                } else {
                    String::new()
                };

                let req = SynthesizeRequest {
                    text,
                    voice_id: voice_id.clone(),
                    ref_audio: ref_audio.clone(),
                    bgm_path: bgm_path.clone(),
                    bgm_volume,
                    speed,
                    trim_silence,
                    studio_eq,
                    auto_duck,
                    output_path: wav_target.to_string_lossy().to_string(),
                    srt_output_path: srt_target,
                };

                let mut step_err: Option<String> = None;
                match client
                    .post(format!("{WORKER_URL}/synthesize"))
                    .json(&req)
                    .send()
                {
                    Ok(resp) => match resp.json::<SynthesizeResponse>() {
                        Ok(body) if body.ok => {
                            if as_mp3 {
                                let mp3_dest = out_dir.join(format!("{stem}.mp3"));
                                if let Err(e) = convert_wav_to_mp3(
                                    &ffmpeg,
                                    &wav_target.to_string_lossy(),
                                    &mp3_dest.to_string_lossy(),
                                ) {
                                    step_err = Some(e);
                                }
                                let _ = std::fs::remove_file(&wav_target);
                            }
                        }
                        Ok(body) => {
                            step_err = Some(
                                body.error
                                    .unwrap_or_else(|| "Lỗi không xác định".into()),
                            );
                        }
                        Err(e) => step_err = Some(e.to_string()),
                    },
                    Err(e) => step_err = Some(e.to_string()),
                }

                if step_err.is_none() {
                    ok_count += 1;
                } else {
                    fail_count += 1;
                }

                let ext = if as_mp3 { "mp3" } else { "wav" };
                let _ = tx.send(WorkerEvent::BatchProgress {
                    done: i + 1,
                    total,
                    last_name: format!("{stem}.{ext}"),
                    err: step_err,
                });
            }

            let _ = tx.send(WorkerEvent::BatchFinished {
                ok_count,
                fail_count,
                out_dir: out_dir_str,
            });
        });
    }

    fn play_raw_path(&mut self, play_key: &str, path: &str, label: &str) {
        self.stop_audio();

        #[cfg(target_os = "macos")]
        let spawn_res = Command::new("afplay").arg(path).spawn();

        #[cfg(target_os = "windows")]
        let spawn_res = {
            let escaped = path.replace('\'', "''");
            let ps_script = format!("(New-Object Media.SoundPlayer '{escaped}').PlaySync()");
            Command::new("powershell")
                .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &ps_script])
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()
        };

        #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
        let spawn_res = Command::new("aplay").arg(path).spawn();

        match spawn_res {
            Ok(child) => {
                self.player_child = Some(child);
                self.playing_id = Some(play_key.to_string());
                self.is_error = false;
                self.status = label.to_string();
            }
            Err(e) => {
                self.is_error = true;
                self.status = format!("Không phát được âm thanh: {e}");
            }
        }
    }

    fn play_audio(&mut self, item: &GeneratedItem) {
        let src = item
            .saved_path
            .as_deref()
            .filter(|p| PathBuf::from(p).exists())
            .unwrap_or(&item.temp_path)
            .to_string();
        if !PathBuf::from(&src).exists() {
            self.is_error = true;
            self.status = format!("File không còn tồn tại trên ổ đĩa: {src}");
            return;
        }
        self.active_audio = Some(item.clone());
        self.play_raw_path(&item.id, &src, &format!("Đang phát {}", item.file_name));
    }

    fn stop_audio(&mut self) {
        if let Some(mut child) = self.player_child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.playing_id = None;
    }

    fn poll_player(&mut self) {
        if let Some(child) = self.player_child.as_mut() {
            if let Ok(Some(_)) = child.try_wait() {
                self.player_child = None;
                self.playing_id = None;
            }
        }
    }

    fn save_audio(&mut self, item: &GeneratedItem, as_mp3: bool) {
        let src_path = item
            .saved_path
            .as_deref()
            .filter(|p| PathBuf::from(p).exists())
            .unwrap_or(&item.temp_path)
            .to_string();

        let outputs_dir = resolve_default_outputs_dir(&self.project_dir);
        let _ = std::fs::create_dir_all(&outputs_dir);

        let stem = PathBuf::from(&item.file_name)
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "vieneu_audio".into());
        let (ext, filter_name) = if as_mp3 {
            ("mp3", "MP3 Audio")
        } else {
            ("wav", "WAV Audio")
        };
        let suggested = format!("{stem}.{ext}");

        if let Some(dest) = rfd::FileDialog::new()
            .set_directory(&outputs_dir)
            .set_file_name(&suggested)
            .add_filter(filter_name, &[ext])
            .save_file()
        {
            let dest_str = dest.to_string_lossy().to_string();
            let result: Result<(), String> = if as_mp3 {
                let ffmpeg = find_ffmpeg(&self.project_dir);
                convert_wav_to_mp3(&ffmpeg, &src_path, &dest_str)
            } else {
                std::fs::copy(&src_path, &dest)
                    .map(|_| ())
                    .map_err(|e| e.to_string())
            };

            match result {
                Ok(_) => {
                    let dest_name = dest
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or(suggested);

                    // Also save companion .srt if available
                    let mut saved_srt: Option<String> = None;
                    if let Some(src_srt) = item
                        .saved_srt_path
                        .as_deref()
                        .or(item.temp_srt_path.as_deref())
                        .filter(|p| PathBuf::from(p).exists())
                    {
                        let dest_srt = dest.with_extension("srt");
                        if std::fs::copy(src_srt, &dest_srt).is_ok() {
                            saved_srt = Some(dest_srt.to_string_lossy().to_string());
                        }
                    }

                    if let Some(active) = self.active_audio.as_mut() {
                        if active.id == item.id {
                            active.saved_path = Some(dest_str.clone());
                            active.saved_srt_path = saved_srt.clone();
                            active.file_name = dest_name.clone();
                        }
                    }
                    for h in &mut self.history {
                        if h.id == item.id {
                            h.saved_path = Some(dest_str.clone());
                            h.saved_srt_path = saved_srt.clone();
                            h.file_name = dest_name.clone();
                        }
                    }
                    persist_saved_history(&self.app_data_dir, &self.history);
                    self.is_error = false;
                    self.status = if saved_srt.is_some() {
                        format!("Đã lưu {dest_name} + phụ đề .srt tại {dest_str}")
                    } else {
                        format!("Đã lưu file thành công: {dest_str}")
                    };
                }
                Err(e) => {
                    self.is_error = true;
                    self.status = format!("Không lưu được file: {e}");
                }
            }
        }
    }

    fn delete_item(&mut self, item_id: &str) {
        if self.playing_id.as_deref() == Some(item_id) {
            self.stop_audio();
        }
        if let Some(pos) = self.history.iter().position(|x| x.id == item_id) {
            let removed = self.history.remove(pos);
            for opt in [
                removed.saved_path.as_deref(),
                removed.saved_srt_path.as_deref(),
                removed.temp_srt_path.as_deref(),
            ] {
                if let Some(p) = opt {
                    let _ = std::fs::remove_file(p);
                }
            }
            if !removed.temp_path.is_empty() {
                let _ = std::fs::remove_file(&removed.temp_path);
            }
            if self.active_audio.as_ref().map(|a| a.id.as_str()) == Some(item_id) {
                self.active_audio = self.history.first().cloned();
            }
            persist_saved_history(&self.app_data_dir, &self.history);
            self.is_error = false;
            self.status = format!("Đã xóa bản ghi {}", removed.file_name);
        }
    }

    fn reveal_in_finder(&self, path: &str) {
        #[cfg(target_os = "macos")]
        let _ = Command::new("open").args(["-R", path]).spawn();

        #[cfg(target_os = "windows")]
        let _ = Command::new("explorer")
            .arg(format!("/select,{path}"))
            .spawn();
    }

    fn open_folder(&self, dir: &str) {
        #[cfg(target_os = "macos")]
        let _ = Command::new("open").arg(dir).spawn();

        #[cfg(target_os = "windows")]
        let _ = Command::new("explorer").arg(dir).spawn();
    }
}

impl Drop for PilotApp {
    fn drop(&mut self) {
        self.stop_audio();
        if let Some(mut child) = self.worker_child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = std::fs::remove_dir_all(std::env::temp_dir().join("vieneu_pilot_preview"));
        let _ = std::fs::remove_dir_all(std::env::temp_dir().join("vieneu_batch_tmp"));
    }
}

impl eframe::App for PilotApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_player();

        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                WorkerEvent::Ready(voices) => {
                    self.is_ready = true;
                    self.is_error = false;
                    self.selected_voice_idx = voices
                        .iter()
                        .position(|v| v.id.eq_ignore_ascii_case("Adam bựa") || v.desc.contains("Adam bựa"))
                        .unwrap_or(0);
                    self.voices = voices;
                    self.status = format!(
                        "Engine sẵn sàng • {} giọng Preset + {} giọng Clone đã lưu",
                        self.voices.len(),
                        self.saved_clones.len()
                    );
                }
                WorkerEvent::StartupError(err) => {
                    self.is_error = true;
                    self.status = err;
                }
                WorkerEvent::SynthDone(Ok(item)) => {
                    self.is_generating = false;
                    self.is_error = false;
                    let srt_note = if item.temp_srt_path.is_some() {
                        " (+ phụ đề .srt)"
                    } else {
                        ""
                    };
                    self.status = format!(
                        "Tạo xong bản nháp ({:.1}s audio) trong {:.2}s{srt_note} — Nghe thử và bấm Lưu nếu ưng ý",
                        item.duration_sec, item.elapsed_sec
                    );
                    self.active_audio = Some(item.clone());
                    self.history.insert(0, item);
                }
                WorkerEvent::SynthDone(Err(err)) => {
                    self.is_generating = false;
                    self.is_error = true;
                    self.status = format!("Lỗi: {err}");
                }
                WorkerEvent::VoicePreviewDone(Ok((key, path))) => {
                    self.previewing_voice_id = None;
                    self.play_raw_path(&format!("voice_preview:{key}"), &path, "Đang phát mẫu giọng...");
                }
                WorkerEvent::VoicePreviewDone(Err(err)) => {
                    self.previewing_voice_id = None;
                    self.is_error = true;
                    self.status = format!("Lỗi nghe thử giọng: {err}");
                }
                WorkerEvent::BatchProgress {
                    done,
                    total,
                    last_name,
                    err,
                } => {
                    self.batch_done = done;
                    self.batch_total = total;
                    if let Some(e) = err {
                        self.batch_log.insert(0, format!("[LỖI] {last_name}: {e}"));
                    } else {
                        self.batch_log.insert(0, format!("[OK] Đã xuất {last_name}"));
                    }
                    self.status = format!("Đang chạy hàng loạt: {done}/{total} ({last_name})");
                }
                WorkerEvent::BatchFinished {
                    ok_count,
                    fail_count,
                    out_dir,
                } => {
                    self.batch_running = false;
                    self.is_error = fail_count > 0 && ok_count == 0;
                    self.status = format!(
                        "Hoàn tất hàng loạt: {ok_count} thành công, {fail_count} lỗi -> {out_dir}"
                    );
                }
            }
        }

        if !self.is_ready
            || self.is_generating
            || self.batch_running
            || self.previewing_voice_id.is_some()
            || self.playing_id.is_some()
        {
            ctx.request_repaint_after(Duration::from_millis(60));
        }

        // Top Studio Header
        egui::TopBottomPanel::top("studio_header")
            .frame(
                egui::Frame::new()
                    .fill(BG_SIDEBAR)
                    .inner_margin(egui::Margin::symmetric(20, 12))
                    .stroke(egui::Stroke::new(1.0_f32, BORDER_SUBTLE)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let (rect, _) =
                        ui.allocate_exact_size(egui::vec2(34.0, 34.0), egui::Sense::hover());
                    ui.painter().rect_filled(rect, 10.0, ACCENT);
                    ui.painter().text(
                        rect.center(),
                        egui::Align2::CENTER_CENTER,
                        "KN",
                        egui::FontId::proportional(13.5),
                        egui::Color32::WHITE,
                    );

                    ui.add_space(6.0);
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new("VieNeu Studio")
                                    .size(17.0)
                                    .strong()
                                    .color(TEXT_PRIMARY),
                            );
                            ui.label(
                                egui::RichText::new("by Khoi Nguyen")
                                    .size(12.0)
                                    .strong()
                                    .color(ACCENT_TEXT),
                            );
                        });
                        ui.label(
                            egui::RichText::new(
                                "Pro Local Vietnamese Voice • FX, Auto-Ducking, SRT & Batch CSV",
                            )
                            .size(11.5)
                            .color(TEXT_MUTED),
                        );
                    });

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let busy = self.is_generating
                            || self.batch_running
                            || self.previewing_voice_id.is_some();
                        let (dot_color, text, bg_tint) = if !self.is_ready && self.is_error {
                            (ROSE, "Lỗi khởi động", egui::Color32::from_rgb(56, 22, 34))
                        } else if busy {
                            (AMBER, "Đang xử lý...", egui::Color32::from_rgb(54, 40, 18))
                        } else if self.is_ready {
                            (
                                EMERALD,
                                "Local Sẵn sàng • 0đ",
                                egui::Color32::from_rgb(16, 46, 38),
                            )
                        } else {
                            (AMBER, "Đang nạp ONNX...", egui::Color32::from_rgb(54, 40, 18))
                        };

                        egui::Frame::new()
                            .fill(bg_tint)
                            .stroke(egui::Stroke::new(1.0_f32, dot_color.gamma_multiply(0.45)))
                            .corner_radius(egui::CornerRadius::same(20))
                            .inner_margin(egui::Margin::symmetric(12, 6))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    if !self.is_ready || busy {
                                        ui.add(egui::Spinner::new().size(12.0).color(dot_color));
                                    } else {
                                        let (r, _) = ui.allocate_exact_size(
                                            egui::vec2(8.0, 8.0),
                                            egui::Sense::hover(),
                                        );
                                        ui.painter().circle_filled(r.center(), 4.0, dot_color);
                                    }
                                    ui.label(
                                        egui::RichText::new(text)
                                            .size(12.0)
                                            .strong()
                                            .color(dot_color),
                                    );
                                });
                            });
                    });
                });
            });

        // Bottom Author Signature Footer
        egui::TopBottomPanel::bottom("studio_footer")
            .frame(
                egui::Frame::new()
                    .fill(BG_SIDEBAR)
                    .inner_margin(egui::Margin::symmetric(18, 6))
                    .stroke(egui::Stroke::new(1.0_f32, BORDER_SUBTLE)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(&self.status)
                                .size(11.5)
                                .color(if self.is_error { ROSE } else { TEXT_MUTED }),
                        )
                        .truncate(),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            egui::RichText::new("© Khoi Nguyen • VieNeu Studio v0.2")
                                .size(11.0)
                                .color(TEXT_MUTED),
                        );
                    });
                });
            });

        // Left Sidebar: Voice Studio (Preset + Saved Clones Library)
        egui::SidePanel::left("voice_sidebar")
            .exact_width(316.0)
            .resizable(false)
            .frame(
                egui::Frame::new()
                    .fill(BG_SIDEBAR)
                    .inner_margin(egui::Margin::same(14))
                    .stroke(egui::Stroke::new(1.0_f32, BORDER_SUBTLE)),
            )
            .show(ctx, |ui| {
                ui.set_max_width(288.0);
                ui.label(
                    egui::RichText::new("THƯ VIỆN GIỌNG ĐỌC")
                        .size(11.0)
                        .strong()
                        .color(TEXT_MUTED),
                );
                ui.add_space(6.0);

                // Segmented Mode Switcher
                egui::Frame::new()
                    .fill(BG_INPUT)
                    .corner_radius(egui::CornerRadius::same(10))
                    .stroke(egui::Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .inner_margin(egui::Margin::same(4))
                    .show(ui, |ui| {
                        ui.columns(2, |cols| {
                            let preset_active = self.voice_mode == VoiceMode::Preset;
                            let btn_preset = egui::Button::new(
                                egui::RichText::new("Giọng có sẵn")
                                    .size(12.5)
                                    .strong()
                                    .color(if preset_active {
                                        egui::Color32::WHITE
                                    } else {
                                        TEXT_MUTED
                                    }),
                            )
                            .fill(if preset_active {
                                ACCENT
                            } else {
                                egui::Color32::TRANSPARENT
                            })
                            .stroke(egui::Stroke::NONE)
                            .corner_radius(egui::CornerRadius::same(7))
                            .min_size(egui::vec2(cols[0].available_width(), 30.0));
                            if cols[0].add(btn_preset).clicked() {
                                self.voice_mode = VoiceMode::Preset;
                            }

                            let clone_active = self.voice_mode == VoiceMode::Clone;
                            let clone_title = if self.saved_clones.is_empty() {
                                "Clone giọng".to_string()
                            } else {
                                format!("Clone ({})", self.saved_clones.len())
                            };
                            let btn_clone = egui::Button::new(
                                egui::RichText::new(clone_title)
                                    .size(12.5)
                                    .strong()
                                    .color(if clone_active {
                                        egui::Color32::WHITE
                                    } else {
                                        TEXT_MUTED
                                    }),
                            )
                            .fill(if clone_active {
                                ACCENT
                            } else {
                                egui::Color32::TRANSPARENT
                            })
                            .stroke(egui::Stroke::NONE)
                            .corner_radius(egui::CornerRadius::same(7))
                            .min_size(egui::vec2(cols[1].available_width(), 30.0));
                            if cols[1].add(btn_clone).clicked() {
                                self.voice_mode = VoiceMode::Clone;
                            }
                        });
                    });

                ui.add_space(10.0);

                match self.voice_mode {
                    VoiceMode::Preset => {
                        egui::Frame::new()
                            .fill(BG_INPUT)
                            .corner_radius(egui::CornerRadius::same(9))
                            .stroke(egui::Stroke::new(1.0_f32, BORDER_SUBTLE))
                            .inner_margin(egui::Margin::symmetric(10, 7))
                            .show(ui, |ui| {
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.voice_search)
                                        .frame(false)
                                        .desired_width(f32::INFINITY)
                                        .hint_text("Tìm tên giọng, Bắc/Nam..."),
                                );
                            });

                        ui.add_space(8.0);

                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = egui::vec2(5.0, 5.0);
                            for filter in [
                                RegionFilter::All,
                                RegionFilter::Female,
                                RegionFilter::Male,
                                RegionFilter::North,
                                RegionFilter::South,
                                RegionFilter::Central,
                            ] {
                                let active = self.region_filter == filter;
                                let pill = egui::Button::new(
                                    egui::RichText::new(filter.label())
                                        .size(11.5)
                                        .color(if active {
                                            egui::Color32::WHITE
                                        } else {
                                            TEXT_MUTED
                                        }),
                                )
                                .fill(if active { ACCENT } else { BG_CARD })
                                .stroke(egui::Stroke::new(
                                    1.0_f32,
                                    if active { ACCENT } else { BORDER_SUBTLE },
                                ))
                                .corner_radius(egui::CornerRadius::same(14));
                                if ui.add(pill).clicked() {
                                    self.region_filter = filter;
                                }
                            }
                        });

                        ui.add_space(10.0);

                        let query = self.voice_search.trim().to_lowercase();
                        let voices_snapshot = self.voices.clone();
                        let mut preview_to_trigger: Option<String> = None;
                        let mut stop_preview = false;

                        egui::ScrollArea::vertical()
                            .id_salt("voice_list_scroll")
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                ui.spacing_mut().item_spacing.y = 7.0;
                                if voices_snapshot.is_empty() {
                                    ui.add_space(20.0);
                                    ui.vertical_centered(|ui| {
                                        ui.add(egui::Spinner::new().size(20.0).color(ACCENT));
                                        ui.add_space(6.0);
                                        ui.label(
                                            egui::RichText::new("Đang tải danh sách giọng...")
                                                .size(12.5)
                                                .color(TEXT_MUTED),
                                        );
                                    });
                                } else {
                                    for (idx, v) in voices_snapshot.iter().enumerate() {
                                        if !self.region_filter.matches(&v.desc) {
                                            continue;
                                        }
                                        if !query.is_empty()
                                            && !v.desc.to_lowercase().contains(&query)
                                            && !v.id.to_lowercase().contains(&query)
                                        {
                                            continue;
                                        }

                                        let selected = self.selected_voice_idx == idx;
                                        let card_fill = if selected { ACCENT_SOFT } else { BG_CARD };
                                        let card_stroke = if selected {
                                            egui::Stroke::new(1.5_f32, ACCENT)
                                        } else {
                                            egui::Stroke::new(1.0_f32, BORDER_SUBTLE)
                                        };

                                        let (name, meta) = split_voice_desc(&v.desc, &v.id);
                                        let play_key = format!("voice_preview:{}", v.id);
                                        let is_playing_preview =
                                            self.playing_id.as_deref() == Some(&play_key);
                                        let is_loading_preview =
                                            self.previewing_voice_id.as_deref() == Some(&v.id);

                                        let resp = egui::Frame::new()
                                            .fill(card_fill)
                                            .stroke(card_stroke)
                                            .corner_radius(egui::CornerRadius::same(10))
                                            .inner_margin(egui::Margin::symmetric(10, 8))
                                            .show(ui, |ui| {
                                                ui.set_width(ui.available_width());
                                                ui.horizontal(|ui| {
                                                    ui.label(
                                                        egui::RichText::new(name)
                                                            .size(13.0)
                                                            .strong()
                                                            .color(TEXT_PRIMARY),
                                                    );
                                                    ui.with_layout(
                                                        egui::Layout::right_to_left(
                                                            egui::Align::Center,
                                                        ),
                                                        |ui| {
                                                            let p_label = if is_loading_preview {
                                                                "..."
                                                            } else if is_playing_preview {
                                                                "Dừng"
                                                            } else {
                                                                "Thử"
                                                            };
                                                            let p_btn = egui::Button::new(
                                                                egui::RichText::new(p_label)
                                                                    .size(11.0)
                                                                    .strong()
                                                                    .color(egui::Color32::WHITE),
                                                            )
                                                            .fill(if is_playing_preview {
                                                                ROSE
                                                            } else {
                                                                egui::Color32::from_rgb(38, 49, 74)
                                                            })
                                                            .corner_radius(
                                                                egui::CornerRadius::same(6),
                                                            );
                                                            if ui
                                                                .add_enabled(
                                                                    self.is_ready
                                                                        && !is_loading_preview,
                                                                    p_btn,
                                                                )
                                                                .clicked()
                                                            {
                                                                if is_playing_preview {
                                                                    stop_preview = true;
                                                                } else {
                                                                    preview_to_trigger =
                                                                        Some(v.id.clone());
                                                                }
                                                            }
                                                        },
                                                    );
                                                });
                                                if !meta.is_empty() {
                                                    ui.add(
                                                        egui::Label::new(
                                                            egui::RichText::new(meta)
                                                                .size(11.0)
                                                                .color(TEXT_MUTED),
                                                        )
                                                        .truncate(),
                                                    );
                                                }
                                            })
                                            .response
                                            .interact(egui::Sense::click());

                                        if resp.clicked() {
                                            self.selected_voice_idx = idx;
                                        }
                                    }
                                }
                            });

                        if stop_preview {
                            self.stop_audio();
                        } else if let Some(vid) = preview_to_trigger {
                            self.trigger_voice_preview(&vid, None, &vid);
                        }
                    }
                    VoiceMode::Clone => {
                        // Add New Clone Form
                        egui::Frame::new()
                            .fill(BG_CARD)
                            .stroke(egui::Stroke::new(1.0_f32, BORDER_SUBTLE))
                            .corner_radius(egui::CornerRadius::same(11))
                            .inner_margin(egui::Margin::same(12))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.label(
                                    egui::RichText::new("Thêm giọng Clone mới (3–10s)")
                                        .size(12.5)
                                        .strong()
                                        .color(TEXT_PRIMARY),
                                );
                                ui.add_space(6.0);

                                egui::Frame::new()
                                    .fill(BG_INPUT)
                                    .stroke(egui::Stroke::new(1.0_f32, BORDER_SUBTLE))
                                    .corner_radius(egui::CornerRadius::same(7))
                                    .inner_margin(egui::Margin::symmetric(8, 6))
                                    .show(ui, |ui| {
                                        ui.add(
                                            egui::TextEdit::singleline(&mut self.new_clone_name)
                                                .frame(false)
                                                .desired_width(f32::INFINITY)
                                                .hint_text("Đặt tên (vd: KOC Hoàng Mai)..."),
                                        );
                                    });

                                ui.add_space(6.0);
                                ui.horizontal(|ui| {
                                    let pick_btn = egui::Button::new(
                                        egui::RichText::new("Chọn file...")
                                            .size(11.5)
                                            .color(TEXT_PRIMARY),
                                    )
                                    .fill(BG_INPUT)
                                    .stroke(egui::Stroke::new(1.0_f32, BORDER_SUBTLE))
                                    .corner_radius(egui::CornerRadius::same(7));
                                    if ui.add(pick_btn).clicked() {
                                        if let Some(file) = rfd::FileDialog::new()
                                            .add_filter(
                                                "Audio",
                                                &["wav", "mp3", "m4a", "aac", "mp4"],
                                            )
                                            .pick_file()
                                        {
                                            if self.new_clone_name.trim().is_empty() {
                                                if let Some(stem) = file.file_stem() {
                                                    self.new_clone_name =
                                                        stem.to_string_lossy().to_string();
                                                }
                                            }
                                            self.new_clone_path =
                                                file.to_string_lossy().to_string();
                                        }
                                    }

                                    let save_btn = egui::Button::new(
                                        egui::RichText::new("Lưu vào thư viện")
                                            .size(11.5)
                                            .strong()
                                            .color(egui::Color32::WHITE),
                                    )
                                    .fill(ACCENT)
                                    .corner_radius(egui::CornerRadius::same(7));
                                    if ui
                                        .add_enabled(!self.new_clone_path.is_empty(), save_btn)
                                        .clicked()
                                    {
                                        self.save_new_clone_to_library();
                                    }
                                });

                                if !self.new_clone_path.is_empty() {
                                    ui.add_space(4.0);
                                    let fname = PathBuf::from(&self.new_clone_path)
                                        .file_name()
                                        .map(|n| n.to_string_lossy().to_string())
                                        .unwrap_or_else(|| self.new_clone_path.clone());
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(format!("File: {fname}"))
                                                .size(11.0)
                                                .color(EMERALD),
                                        )
                                        .truncate(),
                                    );
                                }
                            });

                        ui.add_space(10.0);
                        ui.label(
                            egui::RichText::new(format!(
                                "GIỌNG CLONE ĐÃ LƯU ({})",
                                self.saved_clones.len()
                            ))
                            .size(11.0)
                            .strong()
                            .color(TEXT_MUTED),
                        );
                        ui.add_space(6.0);

                        let clones_snapshot = self.saved_clones.clone();
                        let mut clone_to_delete: Option<String> = None;
                        let mut clone_to_preview: Option<(String, String, String)> = None;
                        let mut stop_preview = false;

                        egui::ScrollArea::vertical()
                            .id_salt("saved_clones_scroll")
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                ui.spacing_mut().item_spacing.y = 7.0;
                                if clones_snapshot.is_empty() {
                                    ui.label(
                                        egui::RichText::new(
                                            "Chưa có giọng Clone nào. Chọn file .m4a/.wav ở trên rồi bấm \"Lưu vào thư viện\" để dùng lại 1-click.",
                                        )
                                        .size(11.5)
                                        .color(TEXT_MUTED),
                                    );
                                } else {
                                    for c in &clones_snapshot {
                                        let selected =
                                            self.selected_clone_id.as_deref() == Some(&c.id);
                                        let card_fill = if selected { ACCENT_SOFT } else { BG_CARD };
                                        let card_stroke = if selected {
                                            egui::Stroke::new(1.5_f32, ACCENT)
                                        } else {
                                            egui::Stroke::new(1.0_f32, BORDER_SUBTLE)
                                        };
                                        let pkey = format!("voice_preview:clone_{}", c.id);
                                        let is_playing_p =
                                            self.playing_id.as_deref() == Some(&pkey);
                                        let is_loading_p = self.previewing_voice_id.as_deref()
                                            == Some(&format!("clone_{}", c.id));

                                        let resp = egui::Frame::new()
                                            .fill(card_fill)
                                            .stroke(card_stroke)
                                            .corner_radius(egui::CornerRadius::same(10))
                                            .inner_margin(egui::Margin::symmetric(10, 8))
                                            .show(ui, |ui| {
                                                ui.set_width(ui.available_width());
                                                ui.horizontal(|ui| {
                                                    ui.add(
                                                        egui::Label::new(
                                                            egui::RichText::new(&c.name)
                                                                .size(13.0)
                                                                .strong()
                                                                .color(TEXT_PRIMARY),
                                                        )
                                                        .truncate(),
                                                    );
                                                    ui.with_layout(
                                                        egui::Layout::right_to_left(
                                                            egui::Align::Center,
                                                        ),
                                                        |ui| {
                                                            let del = egui::Button::new(
                                                                egui::RichText::new("X")
                                                                    .size(10.5)
                                                                    .color(ROSE),
                                                            )
                                                            .fill(egui::Color32::from_rgb(
                                                                45, 22, 32,
                                                            ))
                                                            .corner_radius(
                                                                egui::CornerRadius::same(5),
                                                            );
                                                            if ui.add(del).clicked() {
                                                                clone_to_delete =
                                                                    Some(c.id.clone());
                                                            }

                                                            let p_lbl = if is_loading_p {
                                                                "..."
                                                            } else if is_playing_p {
                                                                "Dừng"
                                                            } else {
                                                                "Thử"
                                                            };
                                                            let p_btn = egui::Button::new(
                                                                egui::RichText::new(p_lbl)
                                                                    .size(11.0)
                                                                    .color(egui::Color32::WHITE),
                                                            )
                                                            .fill(if is_playing_p {
                                                                ROSE
                                                            } else {
                                                                egui::Color32::from_rgb(38, 49, 74)
                                                            })
                                                            .corner_radius(
                                                                egui::CornerRadius::same(5),
                                                            );
                                                            if ui
                                                                .add_enabled(
                                                                    self.is_ready && !is_loading_p,
                                                                    p_btn,
                                                                )
                                                                .clicked()
                                                            {
                                                                if is_playing_p {
                                                                    stop_preview = true;
                                                                } else {
                                                                    clone_to_preview = Some((
                                                                        c.id.clone(),
                                                                        c.audio_path.clone(),
                                                                        c.name.clone(),
                                                                    ));
                                                                }
                                                            }
                                                        },
                                                    );
                                                });
                                                ui.label(
                                                    egui::RichText::new("Giọng Clone cá nhân")
                                                        .size(10.5)
                                                        .color(TEXT_MUTED),
                                                );
                                            })
                                            .response
                                            .interact(egui::Sense::click());

                                        if resp.clicked() {
                                            self.selected_clone_id = Some(c.id.clone());
                                        }
                                    }
                                }
                            });

                        if stop_preview {
                            self.stop_audio();
                        } else if let Some((cid, cpath, cname)) = clone_to_preview {
                            self.trigger_voice_preview(&cid, Some(&cpath), &cname);
                        }
                        if let Some(del_id) = clone_to_delete {
                            self.delete_saved_clone(&del_id);
                        }
                    }
                }
            });

        // Right Main Workspace — FULLY SCROLLABLE
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(BG_APP)
                    .inner_margin(egui::Margin::same(18)),
            )
            .show(ctx, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("main_workspace_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        // Top Mode Switcher: Single vs Batch CSV
                        ui.horizontal(|ui| {
                            for (tab, label) in [
                                (WorkspaceTab::Single, "Tạo đơn lẻ (Single)"),
                                (WorkspaceTab::Batch, "Đọc hàng loạt (Excel)"),
                            ] {
                                let active = self.workspace_tab == tab;
                                let btn = egui::Button::new(
                                    egui::RichText::new(label)
                                        .size(12.5)
                                        .strong()
                                        .color(if active {
                                            egui::Color32::WHITE
                                        } else {
                                            TEXT_MUTED
                                        }),
                                )
                                .fill(if active { ACCENT } else { BG_CARD })
                                .stroke(egui::Stroke::new(
                                    1.0_f32,
                                    if active { ACCENT } else { BORDER_SUBTLE },
                                ))
                                .corner_radius(egui::CornerRadius::same(9))
                                .min_size(egui::vec2(160.0, 32.0));
                                if ui.add(btn).clicked() {
                                    self.workspace_tab = tab;
                                }
                            }
                        });

                        ui.add_space(12.0);

                        // Shared Card: Enterprise Audio Control Deck
                        egui::Frame::new()
                            .fill(BG_CARD)
                            .stroke(egui::Stroke::new(1.0_f32, BORDER_SUBTLE))
                            .corner_radius(egui::CornerRadius::same(14))
                            .inner_margin(egui::Margin::symmetric(18, 14))
                            .show(ui, |ui| {
                                // Row 1: Speed Control with crisp custom filled slider + presets
                                ui.horizontal_wrapped(|ui| {
                                    draw_icon_speed(ui, ACCENT_TEXT);
                                    ui.label(
                                        egui::RichText::new("TỐC ĐỘ ĐỌC")
                                            .size(11.5)
                                            .strong()
                                            .color(TEXT_PRIMARY),
                                    );
                                    egui::Frame::new()
                                        .fill(ACCENT_SOFT)
                                        .stroke(egui::Stroke::new(1.0_f32, ACCENT))
                                        .corner_radius(egui::CornerRadius::same(6))
                                        .inner_margin(egui::Margin::symmetric(8, 3))
                                        .show(ui, |ui| {
                                            ui.label(
                                                egui::RichText::new(format!("{:.2}x", self.speed))
                                                    .size(12.5)
                                                    .strong()
                                                    .color(egui::Color32::WHITE),
                                            );
                                        });

                                    ui.add_space(4.0);
                                    enterprise_slider(
                                        ui,
                                        "speed_slider",
                                        &mut self.speed,
                                        0.85..=1.35,
                                        0.05,
                                        170.0,
                                        ACCENT,
                                    );
                                    ui.add_space(4.0);

                                    for preset in [0.90_f32, 1.00, 1.10, 1.20, 1.30] {
                                        let active = (self.speed - preset).abs() < 0.01;
                                        let p_btn = egui::Button::new(
                                            egui::RichText::new(format!("{preset:.1}x"))
                                                .size(11.0)
                                                .strong()
                                                .color(if active {
                                                    egui::Color32::WHITE
                                                } else {
                                                    TEXT_MUTED
                                                }),
                                        )
                                        .fill(if active { ACCENT } else { BG_INPUT })
                                        .stroke(egui::Stroke::new(
                                            1.0_f32,
                                            if active { ACCENT } else { BORDER_SUBTLE },
                                        ))
                                        .corner_radius(egui::CornerRadius::same(6));
                                        if ui.add(p_btn).clicked() {
                                            self.speed = preset;
                                        }
                                    }
                                });

                                ui.add_space(10.0);

                                // Row 2: Enterprise Toggle Switches
                                ui.horizontal_wrapped(|ui| {
                                    draw_icon_sliders(ui, ACCENT_TEXT);
                                    ui.label(
                                        egui::RichText::new("XỬ LÝ STUDIO")
                                            .size(11.5)
                                            .strong()
                                            .color(TEXT_PRIMARY),
                                    );
                                    ui.add_space(6.0);
                                    enterprise_toggle(ui, &mut self.trim_silence, "Cắt khoảng lặng", ACCENT);
                                    ui.add_space(12.0);
                                    enterprise_toggle(ui, &mut self.studio_eq, "Studio Voice EQ", ACCENT);
                                    ui.add_space(12.0);
                                    enterprise_toggle(ui, &mut self.export_srt, "Xuất kèm phụ đề .srt", EMERALD);
                                });

                                ui.add_space(10.0);
                                ui.separator();
                                ui.add_space(10.0);

                                // Row 3: Background Music (BGM) Deck
                                ui.horizontal_wrapped(|ui| {
                                    draw_icon_music(ui, EMERALD);
                                    ui.label(
                                        egui::RichText::new("NHẠC NỀN (BGM)")
                                            .size(11.5)
                                            .strong()
                                            .color(TEXT_PRIMARY),
                                    );

                                    let pick_bgm = egui::Button::new(
                                        egui::RichText::new("Chọn nhạc nền...")
                                            .size(12.0)
                                            .strong()
                                            .color(egui::Color32::WHITE),
                                    )
                                    .fill(ACCENT)
                                    .corner_radius(egui::CornerRadius::same(7));

                                    if ui.add(pick_bgm).clicked() {
                                        if let Some(file) = rfd::FileDialog::new()
                                            .add_filter(
                                                "Audio",
                                                &["mp3", "wav", "m4a", "aac", "ogg"],
                                            )
                                            .pick_file()
                                        {
                                            self.bgm_path = file.to_string_lossy().to_string();
                                            self.bgm_enabled = true;
                                        }
                                    }

                                    if !self.bgm_path.is_empty() {
                                        ui.add_space(4.0);
                                        enterprise_toggle(ui, &mut self.bgm_enabled, "Bật", EMERALD);

                                        let name = PathBuf::from(&self.bgm_path)
                                            .file_name()
                                            .map(|n| n.to_string_lossy().to_string())
                                            .unwrap_or_else(|| self.bgm_path.clone());
                                        egui::Frame::new()
                                            .fill(BG_INPUT)
                                            .stroke(egui::Stroke::new(1.0_f32, BORDER_SUBTLE))
                                            .corner_radius(egui::CornerRadius::same(6))
                                            .inner_margin(egui::Margin::symmetric(8, 3))
                                            .show(ui, |ui| {
                                                ui.label(
                                                    egui::RichText::new(truncate_chars(&name, 18))
                                                        .size(11.5)
                                                        .strong()
                                                        .color(if self.bgm_enabled {
                                                            EMERALD
                                                        } else {
                                                            TEXT_MUTED
                                                        }),
                                                );
                                            });

                                        let clear_bgm = egui::Button::new(
                                            egui::RichText::new("X").size(10.5).strong().color(ROSE),
                                        )
                                        .fill(egui::Color32::from_rgb(45, 22, 32))
                                        .stroke(egui::Stroke::new(1.0_f32, ROSE.gamma_multiply(0.4)))
                                        .corner_radius(egui::CornerRadius::same(6));
                                        if ui.add(clear_bgm).clicked() {
                                            self.bgm_path.clear();
                                            self.bgm_enabled = false;
                                        }

                                        ui.add_space(6.0);
                                        ui.label(
                                            egui::RichText::new("Âm lượng:")
                                                .size(11.5)
                                                .color(TEXT_MUTED),
                                        );
                                        enterprise_slider(
                                            ui,
                                            "bgm_vol_slider",
                                            &mut self.bgm_volume,
                                            0.05..=0.50,
                                            0.01,
                                            110.0,
                                            EMERALD,
                                        );
                                        let pct = (self.bgm_volume * 100.0).round() as i32;
                                        ui.label(
                                            egui::RichText::new(format!("{pct}%"))
                                                .size(12.0)
                                                .strong()
                                                .color(TEXT_PRIMARY),
                                        );

                                        ui.add_space(6.0);
                                        enterprise_toggle(ui, &mut self.auto_duck, "Auto-Ducking", ACCENT);
                                    } else {
                                        ui.label(
                                            egui::RichText::new(
                                                "Chưa chọn file nhạc (chọn .mp3 / .wav để trộn + Auto-Ducking)",
                                            )
                                            .size(11.5)
                                            .color(TEXT_MUTED),
                                        );
                                    }
                                });
                            });

                        ui.add_space(12.0);

                        match self.workspace_tab {
                            WorkspaceTab::Single => {
                                self.render_single_workspace(ui);
                            }
                            WorkspaceTab::Batch => {
                                self.render_batch_workspace(ui);
                            }
                        }

                        ui.add_space(12.0);
                    });
            });
    }
}

impl PilotApp {
    fn render_single_workspace(&mut self, ui: &mut egui::Ui) {
        // Card: Script Editor
        egui::Frame::new()
            .fill(BG_CARD)
            .stroke(egui::Stroke::new(1.0_f32, BORDER_SUBTLE))
            .corner_radius(egui::CornerRadius::same(14))
            .inner_margin(egui::Margin::same(16))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new("KỊCH BẢN TIẾNG VIỆT")
                            .size(11.5)
                            .strong()
                            .color(TEXT_MUTED),
                    );

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let samples: [(&str, &str); 3] = [
                            (
                                "Review Công nghệ",
                                "Anh em nào hay mang laptop ra quán cà phê thì đừng bỏ qua em sạc nhanh nhỏ gọn này nha. Cắm một phát đầy pin siêu tốc, lại có tới ba cổng sạc cực kỳ tiện lợi luôn.",
                            ),
                            (
                                "Mỹ phẩm",
                                "Mấy bà da dầu mụn nhớ lưu lại ngay em sữa rửa mặt này đi ạ! Rửa xong da mềm mịn không hề bị khô căng, mùi dịu nhẹ thích mê luôn, đang có mã giảm giá ở giỏ hàng nhé.",
                            ),
                            (
                                "Gia dụng TikTok",
                                "Trời ơi mấy bà ơi, từ ngày mua cái máy hút bụi mini này về mình nhàn hẳn luôn. Lực hút siêu mạnh, hút sạch tóc rụng trên giường, giá đang giảm cực sâu bấm giỏ hàng góc trái nha!",
                            ),
                        ];

                        for (label, script) in samples {
                            let chip = egui::Button::new(
                                egui::RichText::new(label).size(11.0).color(TEXT_MUTED),
                            )
                            .fill(BG_INPUT)
                            .stroke(egui::Stroke::new(1.0_f32, BORDER_SUBTLE))
                            .corner_radius(egui::CornerRadius::same(12));
                            if ui.add(chip).clicked() {
                                self.text = script.to_string();
                            }
                        }
                        ui.label(egui::RichText::new("Mẫu nhanh:").size(11.0).color(TEXT_MUTED));
                    });
                });

                ui.add_space(10.0);

                egui::Frame::new()
                    .fill(BG_INPUT)
                    .stroke(egui::Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .corner_radius(egui::CornerRadius::same(10))
                    .inner_margin(egui::Margin::same(12))
                    .show(ui, |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt("script_editor_scroll")
                            .max_height(180.0)
                            .min_scrolled_height(130.0)
                            .show(ui, |ui| {
                                ui.add(
                                    egui::TextEdit::multiline(&mut self.text)
                                        .frame(false)
                                        .font(egui::FontId::proportional(14.0))
                                        .desired_rows(6)
                                        .desired_width(f32::INFINITY)
                                        .hint_text("Nhập kịch bản bán hàng TikTok tiếng Việt tại đây..."),
                                );
                            });
                    });

                ui.add_space(12.0);

                let word_count = self.text.split_whitespace().count();
                let est_sec = (word_count as f32 / (3.4 * self.speed)).ceil() as usize;

                ui.horizontal(|ui| {
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(format!(
                                "{word_count} từ • ~{est_sec}s • Giọng: {}",
                                self.current_voice_label()
                            ))
                            .size(12.0)
                            .color(TEXT_MUTED),
                        )
                        .truncate(),
                    );

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let can_gen = self.is_ready && !self.is_generating && !self.batch_running;
                        let btn_label = if self.is_generating {
                            "Đang tạo giọng..."
                        } else {
                            "Tạo giọng nghe thử"
                        };
                        let primary_btn = egui::Button::new(
                            egui::RichText::new(btn_label)
                                .size(13.5)
                                .strong()
                                .color(egui::Color32::WHITE),
                        )
                        .fill(if can_gen {
                            ACCENT
                        } else {
                            ACCENT.gamma_multiply(0.45)
                        })
                        .corner_radius(egui::CornerRadius::same(10))
                        .min_size(egui::vec2(172.0, 38.0));

                        if ui.add_enabled(can_gen, primary_btn).clicked() {
                            self.trigger_synthesize();
                        }

                        if !self.text.is_empty() {
                            let clear_btn = egui::Button::new(
                                egui::RichText::new("Xoá").size(12.5).color(TEXT_MUTED),
                            )
                            .fill(BG_INPUT)
                            .stroke(egui::Stroke::new(1.0_f32, BORDER_SUBTLE))
                            .corner_radius(egui::CornerRadius::same(9))
                            .min_size(egui::vec2(56.0, 38.0));
                            if ui.add(clear_btn).clicked() {
                                self.text.clear();
                            }
                        }
                    });
                });
            });

        ui.add_space(14.0);

        // Card: Studio Audio Player
        if let Some(active) = self.active_audio.clone() {
            let is_playing = self.playing_id.as_deref() == Some(&active.id);

            egui::Frame::new()
                .fill(BG_CARD)
                .stroke(egui::Stroke::new(
                    1.0_f32,
                    if is_playing {
                        EMERALD.gamma_multiply(0.6)
                    } else {
                        BORDER_SUBTLE
                    },
                ))
                .corner_radius(egui::CornerRadius::same(14))
                .inner_margin(egui::Margin::same(16))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let play_btn = egui::Button::new(
                            egui::RichText::new(if is_playing { "Dừng" } else { "Nghe" })
                                .size(13.0)
                                .strong()
                                .color(egui::Color32::WHITE),
                        )
                        .fill(if is_playing { ROSE } else { EMERALD })
                        .corner_radius(egui::CornerRadius::same(20))
                        .min_size(egui::vec2(72.0, 36.0));

                        if ui.add(play_btn).clicked() {
                            if is_playing {
                                self.stop_audio();
                            } else {
                                self.play_audio(&active);
                            }
                        }

                        ui.add_space(6.0);
                        ui.label(
                            egui::RichText::new(&active.voice_label)
                                .size(13.5)
                                .strong()
                                .color(TEXT_PRIMARY),
                        );
                        let (tag_txt, tag_col) = if active.saved_path.is_some() {
                            ("• Đã lưu", EMERALD)
                        } else {
                            ("• Bản nháp", AMBER)
                        };
                        ui.label(
                            egui::RichText::new(tag_txt)
                                .size(11.5)
                                .strong()
                                .color(tag_col),
                        );

                        if active.saved_srt_path.is_some() || active.temp_srt_path.is_some() {
                            ui.label(
                                egui::RichText::new("• +SRT")
                                    .size(11.0)
                                    .strong()
                                    .color(ACCENT_TEXT),
                            );
                        }

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if let Some(saved) = active.saved_path.as_deref() {
                                let finder_btn = egui::Button::new(
                                    egui::RichText::new("Finder")
                                        .size(12.0)
                                        .color(TEXT_PRIMARY),
                                )
                                .fill(BG_INPUT)
                                .stroke(egui::Stroke::new(1.0_f32, BORDER_SUBTLE))
                                .corner_radius(egui::CornerRadius::same(8))
                                .min_size(egui::vec2(64.0, 32.0));
                                if ui.add(finder_btn).clicked() {
                                    self.reveal_in_finder(saved);
                                }
                            }

                            let save_wav_btn = egui::Button::new(
                                egui::RichText::new("Lưu WAV...")
                                    .size(12.0)
                                    .color(TEXT_PRIMARY),
                            )
                            .fill(BG_INPUT)
                            .stroke(egui::Stroke::new(1.0_f32, BORDER_SUBTLE))
                            .corner_radius(egui::CornerRadius::same(8))
                            .min_size(egui::vec2(82.0, 32.0));
                            if ui.add(save_wav_btn).clicked() {
                                self.save_audio(&active, false);
                            }

                            let save_mp3_btn = egui::Button::new(
                                egui::RichText::new("Lưu MP3...")
                                    .size(12.0)
                                    .strong()
                                    .color(egui::Color32::WHITE),
                            )
                            .fill(ACCENT)
                            .corner_radius(egui::CornerRadius::same(8))
                            .min_size(egui::vec2(92.0, 32.0));
                            if ui.add(save_mp3_btn).clicked() {
                                self.save_audio(&active, true);
                            }
                        });
                    });

                    ui.add_space(6.0);
                    let subtitle = if let Some(saved) = active.saved_path.as_deref() {
                        format!("{} • {}", active.file_name, saved)
                    } else {
                        format!(
                            "Tạo xong trong {:.2}s • {}",
                            active.elapsed_sec, active.preview_text
                        )
                    };
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(subtitle).size(11.5).color(TEXT_MUTED),
                        )
                        .truncate(),
                    );

                    ui.add_space(8.0);
                    draw_waveform(ui, is_playing);
                });

            ui.add_space(14.0);
        }

        // Card: Saved & Recent History
        egui::Frame::new()
            .fill(BG_CARD)
            .stroke(egui::Stroke::new(1.0_f32, BORDER_SUBTLE))
            .corner_radius(egui::CornerRadius::same(14))
            .inner_margin(egui::Margin::same(16))
            .show(ui, |ui| {
                ui.label(
                    egui::RichText::new(format!(
                        "BẢN THU GẦN ĐÂY & ĐÃ LƯU ({})",
                        self.history.len()
                    ))
                    .size(11.5)
                    .strong()
                    .color(TEXT_MUTED),
                );
                ui.add_space(8.0);

                if self.history.is_empty() {
                    ui.label(
                        egui::RichText::new(
                            "Chưa có bản thu nào. Bấm \"Tạo giọng nghe thử\" rồi lưu lại để lần sau mở app tự động nạp lại!",
                        )
                        .size(12.5)
                        .color(TEXT_MUTED),
                    );
                } else {
                    let items = self.history.clone();
                    let mut delete_target: Option<String> = None;

                    for item in &items {
                        let playing_this = self.playing_id.as_deref() == Some(&item.id);
                        egui::Frame::new()
                            .fill(BG_INPUT)
                            .stroke(egui::Stroke::new(
                                1.0_f32,
                                if playing_this {
                                    EMERALD.gamma_multiply(0.6)
                                } else {
                                    BORDER_SUBTLE
                                },
                            ))
                            .corner_radius(egui::CornerRadius::same(9))
                            .inner_margin(egui::Margin::symmetric(10, 8))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    let p_btn = egui::Button::new(
                                        egui::RichText::new(if playing_this {
                                            "Dừng"
                                        } else {
                                            "Nghe"
                                        })
                                        .size(11.5)
                                        .strong()
                                        .color(egui::Color32::WHITE),
                                    )
                                    .fill(if playing_this { ROSE } else { EMERALD })
                                    .corner_radius(egui::CornerRadius::same(6));
                                    if ui.add(p_btn).clicked() {
                                        if playing_this {
                                            self.stop_audio();
                                        } else {
                                            self.play_audio(item);
                                        }
                                    }

                                    ui.label(
                                        egui::RichText::new(&item.voice_label)
                                            .size(12.0)
                                            .strong()
                                            .color(ACCENT_TEXT),
                                    );

                                    let short_preview = truncate_chars(&item.preview_text, 32);
                                    ui.label(
                                        egui::RichText::new(short_preview)
                                            .size(12.0)
                                            .color(TEXT_PRIMARY),
                                    );

                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            let del_btn = egui::Button::new(
                                                egui::RichText::new("Xóa")
                                                    .size(11.0)
                                                    .color(ROSE),
                                            )
                                            .fill(egui::Color32::from_rgb(45, 22, 32))
                                            .corner_radius(egui::CornerRadius::same(6));
                                            if ui.add(del_btn).clicked() {
                                                delete_target = Some(item.id.clone());
                                            }

                                            if let Some(saved) = item.saved_path.as_deref() {
                                                if ui.small_button("Finder").clicked() {
                                                    self.reveal_in_finder(saved);
                                                }
                                                ui.label(
                                                    egui::RichText::new("Đã lưu")
                                                        .size(11.0)
                                                        .color(EMERALD),
                                                );
                                            } else if ui.small_button("Lưu MP3").clicked() {
                                                self.save_audio(item, true);
                                            }
                                        },
                                    );
                                });
                            });
                        ui.add_space(6.0);
                    }

                    if let Some(del_id) = delete_target {
                        self.delete_item(&del_id);
                    }
                }
            });
    }

    fn render_batch_workspace(&mut self, ui: &mut egui::Ui) {
        egui::Frame::new()
            .fill(BG_CARD)
            .stroke(egui::Stroke::new(1.0_f32, BORDER_SUBTLE))
            .corner_radius(egui::CornerRadius::same(14))
            .inner_margin(egui::Margin::same(16))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new("ĐỌC HÀNG LOẠT TỪ FILE EXCEL (.XLSX / .XLS)")
                            .size(11.5)
                            .strong()
                            .color(TEXT_MUTED),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let import_btn = egui::Button::new(
                            egui::RichText::new("Import Excel (.xlsx)...")
                                .size(12.0)
                                .strong()
                                .color(egui::Color32::WHITE),
                        )
                        .fill(ACCENT)
                        .corner_radius(egui::CornerRadius::same(8));
                        if ui.add(import_btn).clicked() {
                            if let Some(file) = rfd::FileDialog::new()
                                .add_filter("Excel Workbook", &["xlsx", "xls"])
                                .pick_file()
                            {
                                match load_excel_to_batch_text(&file) {
                                    Ok((text, count)) => {
                                        self.batch_text = text;
                                        self.is_error = false;
                                        self.status = format!(
                                            "Đã nạp {count} dòng kịch bản từ Excel: {}",
                                            file.display()
                                        );
                                    }
                                    Err(err) => {
                                        self.is_error = true;
                                        self.status = format!("Lỗi đọc file Excel: {err}");
                                    }
                                }
                            }
                        }
                    });
                });

                ui.add_space(6.0);
                ui.label(
                    egui::RichText::new(
                        "File Excel gồm 2 cột: Cột A = Tên file, Cột B = Nội dung đọc (hoặc chỉ 1 cột Nội dung). Có thể sửa trực tiếp bên dưới:",
                    )
                    .size(11.5)
                    .color(TEXT_MUTED),
                );
                ui.add_space(8.0);

                egui::Frame::new()
                    .fill(BG_INPUT)
                    .stroke(egui::Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .corner_radius(egui::CornerRadius::same(10))
                    .inner_margin(egui::Margin::same(12))
                    .show(ui, |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt("batch_editor_scroll")
                            .max_height(200.0)
                            .min_scrolled_height(150.0)
                            .show(ui, |ui| {
                                ui.add(
                                    egui::TextEdit::multiline(&mut self.batch_text)
                                        .frame(false)
                                        .font(egui::FontId::monospace(13.0))
                                        .desired_rows(7)
                                        .desired_width(f32::INFINITY),
                                );
                            });
                    });

                ui.add_space(10.0);

                // Output directory + Format + Run CTA
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        egui::RichText::new("Thư mục xuất:")
                            .size(12.0)
                            .color(TEXT_MUTED),
                    );
                    let dir_short = truncate_chars(&self.batch_out_dir, 36);
                    ui.label(egui::RichText::new(dir_short).size(12.0).color(EMERALD));

                    if ui.small_button("Chọn thư mục...").clicked() {
                        if let Some(folder) = rfd::FileDialog::new().pick_folder() {
                            self.batch_out_dir = folder.to_string_lossy().to_string();
                        }
                    }
                    if ui.small_button("Mở thư mục").clicked() {
                        self.open_folder(&self.batch_out_dir);
                    }
                });

                ui.add_space(10.0);

                let count = parse_batch_lines(&self.batch_text).len();
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("Định dạng:").size(12.0).color(TEXT_MUTED));
                    ui.radio_value(&mut self.batch_format, BatchFormat::Mp3, "MP3 (192k)");
                    ui.radio_value(&mut self.batch_format, BatchFormat::Wav, "WAV gốc");

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let can_run =
                            self.is_ready && !self.batch_running && !self.is_generating && count > 0;
                        let run_label = if self.batch_running {
                            format!("Đang xuất {}/{}...", self.batch_done, self.batch_total)
                        } else {
                            format!("Chạy hàng loạt ({count} file)")
                        };
                        let run_btn = egui::Button::new(
                            egui::RichText::new(run_label)
                                .size(13.0)
                                .strong()
                                .color(egui::Color32::WHITE),
                        )
                        .fill(if can_run {
                            ACCENT
                        } else {
                            ACCENT.gamma_multiply(0.45)
                        })
                        .corner_radius(egui::CornerRadius::same(10))
                        .min_size(egui::vec2(190.0, 38.0));
                        if ui.add_enabled(can_run, run_btn).clicked() {
                            self.trigger_batch();
                        }
                    });
                });

                if self.batch_total > 0 {
                    ui.add_space(12.0);
                    let frac = (self.batch_done as f32) / (self.batch_total.max(1) as f32);
                    ui.add(
                        egui::ProgressBar::new(frac)
                            .text(format!(
                                "Tiến độ: {}/{} file ({:.0}%)",
                                self.batch_done,
                                self.batch_total,
                                frac * 100.0
                            ))
                            .fill(EMERALD),
                    );
                }

                if !self.batch_log.is_empty() {
                    ui.add_space(10.0);
                    egui::Frame::new()
                        .fill(BG_INPUT)
                        .corner_radius(egui::CornerRadius::same(8))
                        .inner_margin(egui::Margin::same(10))
                        .show(ui, |ui| {
                            egui::ScrollArea::vertical()
                                .id_salt("batch_log_scroll")
                                .max_height(140.0)
                                .show(ui, |ui| {
                                    for line in &self.batch_log {
                                        let col = if line.starts_with("[LỖI]") {
                                            ROSE
                                        } else {
                                            EMERALD
                                        };
                                        ui.label(egui::RichText::new(line).size(11.5).color(col));
                                    }
                                });
                        });
                }
            });
    }
}

fn cell_to_string(cell: &Data) -> String {
    match cell {
        Data::Empty => String::new(),
        Data::String(s) => s.trim().to_string(),
        Data::Float(f) => {
            if (f.fract()).abs() < f64::EPSILON {
                format!("{}", *f as i64)
            } else {
                f.to_string()
            }
        }
        Data::Int(i) => i.to_string(),
        Data::Bool(b) => b.to_string(),
        other => other.to_string().trim().to_string(),
    }
}

fn load_excel_to_batch_text(path: &PathBuf) -> Result<(String, usize), String> {
    let mut wb = open_workbook_auto(path).map_err(|e| e.to_string())?;
    let sheet_name = wb
        .sheet_names()
        .first()
        .cloned()
        .ok_or_else(|| "File Excel không có sheet nào.".to_string())?;
    let range = wb
        .worksheet_range(&sheet_name)
        .map_err(|e| e.to_string())?;

    let mut lines = Vec::new();
    for (row_idx, row) in range.rows().enumerate() {
        let col0 = row.first().map(cell_to_string).unwrap_or_default();
        let col1 = row.get(1).map(cell_to_string).unwrap_or_default();

        if col0.is_empty() && col1.is_empty() {
            continue;
        }
        // Skip header row
        if row_idx == 0 {
            let l0 = col0.to_lowercase();
            let l1 = col1.to_lowercase();
            if l0.contains("tên")
                || l0.contains("ten_file")
                || l0 == "name"
                || l0 == "filename"
                || l0 == "stt"
                || l1.contains("nội dung")
                || l1.contains("noi_dung")
                || l1 == "text"
                || l1 == "script"
            {
                continue;
            }
        }

        if !col1.is_empty() {
            let clean_text = col1.replace('\n', " ");
            lines.push(format!("{col0} | {clean_text}"));
        } else {
            let clean_text = col0.replace('\n', " ");
            lines.push(format!("excel_{:02} | {clean_text}", lines.len() + 1));
        }
    }

    if lines.is_empty() {
        return Err("Không tìm thấy dòng dữ liệu nào trong sheet đầu tiên.".into());
    }
    let count = lines.len();
    Ok((lines.join("\n"), count))
}

fn parse_batch_lines(raw: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (idx, line) in raw.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        // Skip common CSV header
        let lower = trimmed.to_lowercase();
        if idx == 0 && (lower.starts_with("name,") || lower.starts_with("filename,") || lower.starts_with("ten_file")) {
            continue;
        }
        let (stem_raw, text_raw) = if let Some((l, r)) = trimmed.split_once('|') {
            (l.trim().to_string(), r.trim().to_string())
        } else if let Some((l, r)) = trimmed.split_once(',') {
            // Treat as CSV `filename,text` only if left side looks like a short filename
            if l.trim().len() <= 32 && !l.trim().contains(' ') {
                (l.trim().to_string(), r.trim().trim_matches('"').to_string())
            } else {
                (format!("batch_{:02}", out.len() + 1), trimmed.to_string())
            }
        } else {
            (format!("batch_{:02}", out.len() + 1), trimmed.to_string())
        };

        if text_raw.is_empty() {
            continue;
        }
        let safe_stem: String = stem_raw
            .chars()
            .map(|c| {
                if c.is_alphanumeric() || c == '_' || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let final_stem = if safe_stem.is_empty() {
            format!("batch_{:02}", out.len() + 1)
        } else {
            safe_stem
        };
        out.push((final_stem, text_raw));
    }
    out
}

fn convert_wav_to_mp3(ffmpeg: &str, src_wav: &str, dest_mp3: &str) -> Result<(), String> {
    let mut cmd = Command::new(ffmpeg);
    cmd.args([
        "-y",
        "-i",
        src_wav,
        "-codec:a",
        "libmp3lame",
        "-b:a",
        "192k",
        dest_mp3,
    ]);
    #[cfg(target_os = "windows")]
    cmd.creation_flags(CREATE_NO_WINDOW);

    match cmd.output() {
        Ok(out) if out.status.success() => Ok(()),
        Ok(out) => Err(format!(
            "Lỗi ffmpeg xuất MP3: {}",
            String::from_utf8_lossy(&out.stderr)
        )),
        Err(e) => Err(format!("Không chạy được ffmpeg ({ffmpeg}): {e}")),
    }
}

fn now_millis() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max_chars).collect();
        out.push_str("...");
        out
    }
}

fn enterprise_slider(
    ui: &mut egui::Ui,
    id_str: &str,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    step: f32,
    width: f32,
    accent: egui::Color32,
) {
    let min = *range.start();
    let max = *range.end();
    let desired = egui::vec2(width, 22.0);
    let (rect, response) = ui.allocate_exact_size(desired, egui::Sense::click_and_drag());
    let _id = ui.make_persistent_id(id_str);

    let track_h = 6.0;
    let pad = 9.0;
    let track_left = rect.left() + pad;
    let track_right = rect.right() - pad;
    let track_w = (track_right - track_left).max(1.0);

    if response.dragged() || response.clicked() {
        if let Some(pos) = response.interact_pointer_pos() {
            let t = ((pos.x - track_left) / track_w).clamp(0.0, 1.0);
            let mut v = min + t * (max - min);
            if step > 0.0 {
                v = (v / step).round() * step;
            }
            *value = v.clamp(min, max);
        }
    }

    let frac = ((*value - min) / (max - min).max(0.0001)).clamp(0.0, 1.0);
    let cy = rect.center().y;
    let thumb_x = track_left + frac * track_w;

    let painter = ui.painter();
    // Background track (high contrast)
    let bg_rect = egui::Rect::from_min_max(
        egui::pos2(track_left, cy - track_h * 0.5),
        egui::pos2(track_right, cy + track_h * 0.5),
    );
    painter.rect_filled(bg_rect, 3.0, BG_TRACK);

    // Active filled track
    let fill_rect = egui::Rect::from_min_max(
        egui::pos2(track_left, cy - track_h * 0.5),
        egui::pos2(thumb_x, cy + track_h * 0.5),
    );
    painter.rect_filled(fill_rect, 3.0, accent);

    // Crisp Enterprise Thumb
    let radius = if response.hovered() || response.dragged() {
        8.0
    } else {
        7.0
    };
    painter.circle(
        egui::pos2(thumb_x, cy),
        radius,
        egui::Color32::WHITE,
        egui::Stroke::new(2.0_f32, accent),
    );
}

fn enterprise_toggle(ui: &mut egui::Ui, on: &mut bool, label: &str, active_color: egui::Color32) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let desired = egui::vec2(36.0, 20.0);
        let (rect, mut response) = ui.allocate_exact_size(desired, egui::Sense::click());
        if response.clicked() {
            *on = !*on;
            response.mark_changed();
        }
        let how_on = ui.ctx().animate_bool_responsive(response.id, *on);
        let radius = rect.height() * 0.5;
        let bg = if *on { active_color } else { BG_TRACK };
        let border = if *on {
            active_color
        } else {
            egui::Color32::from_rgb(65, 82, 112)
        };
        ui.painter()
            .rect(rect, radius, bg, egui::Stroke::new(1.0_f32, border), egui::StrokeKind::Inside);

        let circle_x = egui::lerp((rect.left() + radius)..=(rect.right() - radius), how_on);
        let knob_color = if *on {
            egui::Color32::WHITE
        } else {
            egui::Color32::from_rgb(203, 213, 225)
        };
        ui.painter()
            .circle_filled(egui::pos2(circle_x, rect.center().y), radius - 3.0, knob_color);

        let lbl = ui.add(
            egui::Label::new(
                egui::RichText::new(label)
                    .size(12.0)
                    .color(if *on { TEXT_PRIMARY } else { TEXT_MUTED }),
            )
            .sense(egui::Sense::click()),
        );
        if lbl.clicked() {
            *on = !*on;
        }
    });
}

fn draw_icon_speed(ui: &mut egui::Ui, color: egui::Color32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(16.0, 16.0), egui::Sense::hover());
    let p = ui.painter();
    let c = rect.center();
    p.circle_stroke(c, 6.5, egui::Stroke::new(1.5_f32, color));
    p.line_segment(
        [c, egui::pos2(c.x + 3.8, c.y - 3.2)],
        egui::Stroke::new(1.6_f32, color),
    );
    p.circle_filled(c, 1.5, color);
}

fn draw_icon_sliders(ui: &mut egui::Ui, color: egui::Color32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(16.0, 16.0), egui::Sense::hover());
    let p = ui.painter();
    let stroke = egui::Stroke::new(1.5_f32, color);
    for (i, kx) in [0.35_f32, 0.70, 0.45].iter().enumerate() {
        let y = rect.top() + 3.5 + i as f32 * 4.5;
        p.line_segment([egui::pos2(rect.left() + 1.5, y), egui::pos2(rect.right() - 1.5, y)], stroke);
        let cx = rect.left() + 1.5 + kx * (rect.width() - 3.0);
        p.circle_filled(egui::pos2(cx, y), 2.0, color);
    }
}

fn draw_icon_music(ui: &mut egui::Ui, color: egui::Color32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(16.0, 16.0), egui::Sense::hover());
    let p = ui.painter();
    let stroke = egui::Stroke::new(1.6_f32, color);
    let x1 = rect.left() + 5.5;
    let x2 = rect.right() - 3.5;
    p.line_segment([egui::pos2(x1, rect.bottom() - 3.5), egui::pos2(x1, rect.top() + 3.0)], stroke);
    p.line_segment([egui::pos2(x2, rect.bottom() - 4.5), egui::pos2(x2, rect.top() + 2.0)], stroke);
    p.line_segment([egui::pos2(x1, rect.top() + 3.0), egui::pos2(x2, rect.top() + 2.0)], stroke);
    p.circle_filled(egui::pos2(x1 - 1.5, rect.bottom() - 3.0), 2.2, color);
    p.circle_filled(egui::pos2(x2 - 1.5, rect.bottom() - 4.0), 2.2, color);
}

fn draw_waveform(ui: &mut egui::Ui, is_playing: bool) {
    let desired = egui::vec2(ui.available_width(), 30.0);
    let (rect, _) = ui.allocate_exact_size(desired, egui::Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, 8.0, BG_INPUT);

    let bar_count = 48usize;
    let gap = 4.0;
    let total_w = rect.width() - 20.0;
    let bar_w = ((total_w - gap * (bar_count as f32 - 1.0)) / bar_count as f32).max(2.0);
    let time = ui.input(|i| i.time) as f32;

    for i in 0..bar_count {
        let base = ((i as f32 * 0.73).sin().abs() * 0.55 + (i as f32 * 1.37).cos().abs() * 0.45)
            .clamp(0.18, 1.0);
        let amp = if is_playing {
            let wave = ((time * 7.5 + i as f32 * 0.45).sin() * 0.5 + 0.5).clamp(0.25, 1.0);
            (base * 0.5 + wave * 0.5).clamp(0.18, 1.0)
        } else {
            base * 0.55
        };

        let h = (rect.height() - 10.0) * amp;
        let x = rect.left() + 10.0 + i as f32 * (bar_w + gap);
        let y_mid = rect.center().y;
        let bar_rect = egui::Rect::from_min_max(
            egui::pos2(x, y_mid - h * 0.5),
            egui::pos2(x + bar_w, y_mid + h * 0.5),
        );
        let color = if is_playing {
            EMERALD.gamma_multiply(0.85)
        } else {
            ACCENT.gamma_multiply(0.45)
        };
        painter.rect_filled(bar_rect, 2.0, color);
    }
}

fn split_voice_desc<'a>(desc: &'a str, fallback_id: &'a str) -> (&'a str, &'a str) {
    if let Some((left, right)) = desc.split_once('—') {
        (left.trim(), right.trim())
    } else {
        (fallback_id, desc)
    }
}

fn resolve_app_data_dir() -> PathBuf {
    #[cfg(target_os = "macos")]
    if let Ok(home) = std::env::var("HOME") {
        return PathBuf::from(home).join("Library/Application Support/VieNeuStudio");
    }
    #[cfg(target_os = "windows")]
    if let Ok(appdata) = std::env::var("LOCALAPPDATA") {
        return PathBuf::from(appdata).join("VieNeuStudio");
    }
    std::env::temp_dir().join("VieNeuStudio")
}

fn load_saved_history(app_data_dir: &PathBuf) -> Vec<GeneratedItem> {
    let path = app_data_dir.join("history.json");
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let Ok(items) = serde_json::from_str::<Vec<GeneratedItem>>(&raw) else {
        return Vec::new();
    };
    items
        .into_iter()
        .filter(|it| {
            it.saved_path
                .as_deref()
                .map(|p| PathBuf::from(p).exists())
                .unwrap_or(false)
        })
        .collect()
}

fn persist_saved_history(app_data_dir: &PathBuf, history: &[GeneratedItem]) {
    let saved_only: Vec<&GeneratedItem> = history
        .iter()
        .filter(|it| it.saved_path.is_some())
        .collect();
    if let Ok(json) = serde_json::to_string_pretty(&saved_only) {
        let _ = std::fs::write(app_data_dir.join("history.json"), json);
    }
}

fn load_saved_clones(app_data_dir: &PathBuf) -> Vec<SavedClone> {
    let path = app_data_dir.join("saved_clones.json");
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let Ok(items) = serde_json::from_str::<Vec<SavedClone>>(&raw) else {
        return Vec::new();
    };
    items
        .into_iter()
        .filter(|c| PathBuf::from(&c.audio_path).exists())
        .collect()
}

fn persist_saved_clones(app_data_dir: &PathBuf, clones: &[SavedClone]) {
    if let Ok(json) = serde_json::to_string_pretty(clones) {
        let _ = std::fs::write(app_data_dir.join("saved_clones.json"), json);
    }
}

fn configure_studio_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.window_fill = BG_APP;
    visuals.panel_fill = BG_APP;
    visuals.extreme_bg_color = BG_INPUT;
    visuals.widgets.noninteractive.bg_fill = BG_CARD;
    visuals.widgets.noninteractive.fg_stroke = egui::Stroke::new(1.0_f32, TEXT_PRIMARY);
    visuals.widgets.inactive.bg_fill = BG_TRACK;
    visuals.widgets.inactive.bg_stroke = egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(65, 82, 112));
    visuals.widgets.inactive.fg_stroke = egui::Stroke::new(1.2_f32, TEXT_PRIMARY);
    visuals.widgets.hovered.bg_fill = egui::Color32::from_rgb(30, 41, 62);
    visuals.widgets.hovered.fg_stroke = egui::Stroke::new(1.0_f32, egui::Color32::WHITE);
    visuals.widgets.active.bg_fill = ACCENT;
    visuals.selection.bg_fill = ACCENT_SOFT;
    visuals.selection.stroke = egui::Stroke::new(1.0_f32, ACCENT);
    ctx.set_visuals(visuals);

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = egui::vec2(8.0, 8.0);
    style.spacing.button_padding = egui::vec2(10.0, 6.0);
    ctx.set_style(style);
}

fn resolve_project_dir() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            let mac_res = exe_dir.join("../Resources");
            if mac_res.join("tts_worker/server.py").exists() {
                return mac_res.canonicalize().unwrap_or(mac_res);
            }
            if exe_dir.join("tts_worker/server.py").exists() {
                return exe_dir.to_path_buf();
            }
        }
    }
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    if manifest.join("tts_worker/server.py").exists() {
        return manifest;
    }
    std::env::current_dir().unwrap_or(manifest)
}

fn resolve_default_outputs_dir(project_dir: &PathBuf) -> PathBuf {
    if !project_dir.to_string_lossy().contains(".app/") {
        return project_dir.join("outputs");
    }
    if let Ok(home) = std::env::var("HOME") {
        return PathBuf::from(home).join("Downloads/VieNeuOutputs");
    }
    std::env::temp_dir().join("VieNeuOutputs")
}

fn find_ffmpeg(project_dir: &PathBuf) -> String {
    let local_bin = if cfg!(target_os = "windows") {
        project_dir.join("bin/ffmpeg.exe")
    } else {
        project_dir.join("bin/ffmpeg")
    };
    if local_bin.exists() {
        return local_bin.to_string_lossy().to_string();
    }
    for candidate in ["/opt/homebrew/bin/ffmpeg", "/usr/local/bin/ffmpeg"] {
        if PathBuf::from(candidate).exists() {
            return candidate.to_string();
        }
    }
    if cfg!(target_os = "windows") {
        "ffmpeg.exe".to_string()
    } else {
        "ffmpeg".to_string()
    }
}

fn find_venv_python(project_dir: &PathBuf) -> Option<PathBuf> {
    let rel = if cfg!(target_os = "windows") {
        ".venv/Scripts/python.exe"
    } else {
        ".venv/bin/python"
    };

    let mut candidates = vec![project_dir.join(rel)];

    if let Ok(home) = std::env::var("HOME") {
        candidates.push(
            PathBuf::from(&home)
                .join("Library/Application Support/VieNeuStudio")
                .join(rel),
        );
    }
    if let Ok(appdata) = std::env::var("LOCALAPPDATA") {
        candidates.push(PathBuf::from(&appdata).join("VieNeuStudio").join(rel));
    }
    candidates.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(rel));

    candidates.into_iter().find(|p| p.exists())
}

fn spawn_python_worker(project_dir: &PathBuf, tx: &Sender<WorkerEvent>) -> Option<Child> {
    let worker_script = project_dir.join("tts_worker/server.py");
    if !worker_script.exists() {
        let _ = tx.send(WorkerEvent::StartupError(format!(
            "Thiếu tts_worker/server.py tại {}",
            project_dir.display()
        )));
        return None;
    }

    let venv_python = match find_venv_python(project_dir) {
        Some(p) => p,
        None => {
            let _ = tx.send(WorkerEvent::StartupError(
                "Chưa cài môi trường VieNeu-TTS (.venv). Hãy chạy script Install-Runtime trước."
                    .into(),
            ));
            return None;
        }
    };

    let mut cmd = Command::new(&venv_python);
    cmd.arg(&worker_script)
        .current_dir(project_dir)
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());

    #[cfg(target_os = "windows")]
    cmd.creation_flags(CREATE_NO_WINDOW);

    match cmd.spawn() {
        Ok(child) => Some(child),
        Err(e) => {
            let _ = tx.send(WorkerEvent::StartupError(format!(
                "Không khởi chạy được worker: {e}"
            )));
            None
        }
    }
}

fn load_vietnamese_font(ctx: &egui::Context) {
    #[cfg(target_os = "macos")]
    let candidates = [
        "/System/Library/Fonts/Supplemental/Arial Unicode.ttf",
        "/System/Library/Fonts/SFNS.ttf",
        "/System/Library/Fonts/Supplemental/Arial.ttf",
    ];
    #[cfg(target_os = "windows")]
    let candidates = [
        "C:\\Windows\\Fonts\\segoeui.ttf",
        "C:\\Windows\\Fonts\\arial.ttf",
        "C:\\Windows\\Fonts\\tahoma.ttf",
    ];
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    let candidates = [
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
    ];

    for path in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            let mut fonts = egui::FontDefinitions::default();
            fonts.font_data.insert(
                "system_vn".to_owned(),
                egui::FontData::from_owned(bytes).into(),
            );
            fonts
                .families
                .entry(egui::FontFamily::Proportional)
                .or_default()
                .insert(0, "system_vn".to_owned());
            fonts
                .families
                .entry(egui::FontFamily::Monospace)
                .or_default()
                .push("system_vn".to_owned());
            ctx.set_fonts(fonts);
            return;
        }
    }
}

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("VieNeu Studio by Khoi Nguyen")
            .with_inner_size([1100.0, 740.0])
            .with_min_inner_size([920.0, 620.0]),
        ..Default::default()
    };

    eframe::run_native(
        "VieNeu Studio",
        options,
        Box::new(|cc| Ok(Box::new(PilotApp::new(cc)))),
    )
}
